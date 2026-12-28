//! Async MQTT 5.0 client task using `mountain-mqtt` over `embassy-net` TCP/DNS.
//!
//! Split into three focused submodules:
//! - [`mod`](self): Embassy task lifecycle, static topic configuration, and reconnect loop.
//! - [`transport`]: Typed DNS resolution errors, TCP connect, and absolute-deadline packet I/O.
//! - [`session`]: MQTT 5.0 protocol handshake, `MaximumPacketSize` / `ServerKeepAlive`,
//!   outbound-only keepalive scheduling via `weather_core::mqtt_session`, and sensor ingestion.

mod session;
mod transport;

use embassy_net::Stack;
use embassy_net::tcp::TcpSocket;
use embassy_time::{Duration, Timer};
use weather_core::mqtt::{MQTT_PACKET_BUF_SIZE, format_client_id, parse_broker_uri};
use weather_core::sensors::TopicMap;

use crate::config;
use crate::state::SharedSensors;

/// Bounded timeout for DNS lookup, TCP connect, and broker ACKs/PINGRESP.
pub(super) const MQTT_IO_TIMEOUT: Duration = Duration::from_secs(10);
/// Bounded I/O timeout in milliseconds for `weather_core::mqtt_session` calculations.
pub(super) const MQTT_IO_TIMEOUT_MS: u64 = MQTT_IO_TIMEOUT.as_millis();
/// Delay before attempting to reconnect after any transport or protocol error.
const MQTT_RECONNECT_DELAY: Duration = Duration::from_secs(5);

/// TCP socket receive buffer size (bytes).
const TCP_RX_BUF_SIZE: usize = 2048;
/// TCP socket transmit buffer size (bytes).
const TCP_TX_BUF_SIZE: usize = 1024;

/// Configured MQTT topic paths mapped to `weather_core::sensors`.
pub const TOPICS: TopicMap<'static> = TopicMap {
    temp_outside: config::MQTT_TOPIC_TEMP_OUTSIDE,
    temp_inside: config::MQTT_TOPIC_TEMP_INSIDE,
    humidity: config::MQTT_TOPIC_HUMIDITY,
    illuminance: config::MQTT_TOPIC_ILLUMINANCE,
    system_date: config::MQTT_TOPIC_SYSTEM_DATE,
    system_time: config::MQTT_TOPIC_SYSTEM_TIME,
};

pub(super) const ALL_SUBSCRIPTION_TOPICS: [&str; 6] = [
    TOPICS.temp_outside,
    TOPICS.temp_inside,
    TOPICS.humidity,
    TOPICS.illuminance,
    TOPICS.system_date,
    TOPICS.system_time,
];

/// Connects to the configured MQTT broker, subscribes to all weather/clock topics,
/// and ingests updates into `sensors` with automatic reconnection.
#[embassy_executor::task]
pub async fn mqtt_task(
    stack: Stack<'static>,
    sta_mac: [u8; 6],
    sensors: &'static SharedSensors,
) -> ! {
    let broker = parse_broker_uri(config::MQTT_BROKER_URI)
        .expect("MQTT_BROKER_URI was validated by build.rs");
    let client_id = format_client_id(config::MQTT_CLIENT_ID, sta_mac)
        .expect("MQTT_CLIENT_ID was validated by build.rs");

    log::info!(
        "MQTT: client_id='{}', broker={}:{}, auth={}",
        client_id.as_str(),
        broker.host,
        broker.port,
        if config::MQTT_USERNAME.is_some() || config::MQTT_PASSWORD.is_some() {
            "configured"
        } else {
            "anonymous"
        }
    );

    let mut rx_buf = [0u8; TCP_RX_BUF_SIZE];
    let mut tx_buf = [0u8; TCP_TX_BUF_SIZE];
    let mut pkt_buf = [0u8; MQTT_PACKET_BUF_SIZE];

    loop {
        stack.wait_link_up().await;
        stack.wait_config_up().await;

        let broker_ip = match transport::resolve_broker_host(stack, broker.host).await {
            Ok(ip) => ip,
            Err(err) => {
                log::warn!("MQTT: failed to resolve '{}': {}", broker.host, err);
                Timer::after(MQTT_RECONNECT_DELAY).await;
                continue;
            }
        };

        // Do not set a `smoltcp` socket timeout: in `smoltcp` 0.12 it aborts an idle
        // `ESTABLISHED` socket after N seconds of broker silence even when the TX buffer
        // is empty. Every connect, read, write, and `PINGRESP` exchange is bounded
        // explicitly by `embassy_time::with_timeout` and `Deadline`.
        let mut socket = TcpSocket::new(stack, &mut rx_buf, &mut tx_buf);

        log::info!("MQTT: connecting TCP to {}:{}...", broker_ip, broker.port);
        if let Err(err) = transport::connect_tcp(&mut socket, broker_ip, broker.port).await {
            log::warn!("MQTT: TCP connect failed: {}", err);
            socket.abort();
            Timer::after(MQTT_RECONNECT_DELAY).await;
            continue;
        }

        let err = session::run_session(
            stack,
            &mut socket,
            &mut pkt_buf,
            client_id.as_str(),
            sensors,
        )
        .await;
        log::warn!("MQTT: session ended ({}); reconnecting in 5s", err);

        socket.close();
        socket.abort();
        Timer::after(MQTT_RECONNECT_DELAY).await;
    }
}
