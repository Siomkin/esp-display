//! Async MQTT client task using `mountain-mqtt` over `embassy-net` TCP/DNS.

use core::fmt;
use core::net::Ipv4Addr;

use embassy_futures::select::{Either, select};
use embassy_net::dns::{DnsQueryType, DnsSocket};
use embassy_net::tcp::TcpSocket;
use embassy_net::{IpAddress, Stack};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_time::{Duration, Instant, Timer, with_timeout};
use mountain_mqtt::client_state::{
    ClientState, ClientStateError, ClientStateNoQueue, ClientStateReceiveEvent,
};
use mountain_mqtt::codec::write::Write as MqttPacketWrite;
use mountain_mqtt::data::packet_identifier::PacketIdentifier;
use mountain_mqtt::data::property::ConnectProperty;
use mountain_mqtt::data::quality_of_service::QualityOfService;
use mountain_mqtt::data::reason_code::{DisconnectReasonCode, PublishReasonCode};
use mountain_mqtt::embedded_io_async::ConnectionEmbedded;
use mountain_mqtt::error::{PacketReadError, PacketWriteError};
use mountain_mqtt::packet_client::PacketClient;
use mountain_mqtt::packets::connect::Connect;
use mountain_mqtt::packets::packet::Packet;
use mountain_mqtt::packets::packet_generic::PacketGeneric;
use mountain_mqtt::packets::puback::Puback;
use weather_core::mqtt::{format_client_id, parse_broker_uri};
use weather_core::sensors::{IngestOutcome, SensorField, SensorState, TopicMap};

use crate::config;

/// MQTT keepalive interval advertised to the broker in seconds.
const MQTT_KEEPALIVE_SECS: u16 = 30;
/// Send a `PINGREQ` after half the keepalive window of silence.
const MQTT_PING_INTERVAL: Duration = Duration::from_secs(15);
/// Bounded timeout for DNS lookup, TCP connect, and broker ACKs/PINGRESP.
const MQTT_IO_TIMEOUT: Duration = Duration::from_secs(10);
/// Delay before attempting to reconnect after any transport or protocol error.
const MQTT_RECONNECT_DELAY: Duration = Duration::from_secs(5);

/// TCP socket receive buffer size (bytes).
const TCP_RX_BUF_SIZE: usize = 2048;
/// TCP socket transmit buffer size (bytes).
const TCP_TX_BUF_SIZE: usize = 1024;
/// Scratch buffer for encoding/decoding a single MQTT packet.
const MQTT_PACKET_BUF_SIZE: usize = 512;
/// Maximum number of MQTT v5 properties decoded per incoming packet (e.g. Mosquitto CONNACK).
const MAX_MQTT_PROPERTIES: usize = 16;

/// Configured MQTT topic paths mapped to `weather_core::sensors`.
pub const TOPICS: TopicMap<'static> = TopicMap {
    temp_outside: config::MQTT_TOPIC_TEMP_OUTSIDE,
    temp_inside: config::MQTT_TOPIC_TEMP_INSIDE,
    humidity: config::MQTT_TOPIC_HUMIDITY,
    illuminance: config::MQTT_TOPIC_ILLUMINANCE,
    system_date: config::MQTT_TOPIC_SYSTEM_DATE,
    system_time: config::MQTT_TOPIC_SYSTEM_TIME,
};

const ALL_SUBSCRIPTION_TOPICS: [&str; 6] = [
    TOPICS.temp_outside,
    TOPICS.temp_inside,
    TOPICS.humidity,
    TOPICS.illuminance,
    TOPICS.system_date,
    TOPICS.system_time,
];

type SensorMutex = Mutex<CriticalSectionRawMutex, SensorState>;

#[derive(Debug)]
enum SessionError {
    Timeout,
    LinkDown,
    PeerClosed,
    PacketWrite(PacketWriteError),
    PacketRead(PacketReadError),
    State(ClientStateError),
    Disconnected(DisconnectReasonCode),
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout => f.write_str("operation timed out"),
            Self::LinkDown => f.write_str("wifi link dropped"),
            Self::PeerClosed => f.write_str("broker closed tcp connection"),
            Self::PacketWrite(err) => write!(f, "packet write failed: {err}"),
            Self::PacketRead(err) => write!(f, "packet read failed: {err}"),
            Self::State(err) => write!(f, "mqtt protocol/auth error: {err}"),
            Self::Disconnected(code) => write!(f, "broker sent disconnect ({code:?})"),
        }
    }
}

/// Connects to the configured MQTT broker, subscribes to all weather/clock topics,
/// and ingests updates into `sensors` with automatic reconnection.
#[embassy_executor::task]
pub async fn mqtt_task(
    stack: Stack<'static>,
    sta_mac: [u8; 6],
    sensors: &'static SensorMutex,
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

        let broker_ip = match resolve_broker_host(stack, broker.host).await {
            Ok(ip) => ip,
            Err(()) => {
                Timer::after(MQTT_RECONNECT_DELAY).await;
                continue;
            }
        };

        let mut socket = TcpSocket::new(stack, &mut rx_buf, &mut tx_buf);
        socket.set_timeout(Some(MQTT_IO_TIMEOUT));

        log::info!("MQTT: connecting TCP to {}:{}...", broker_ip, broker.port);
        match with_timeout(MQTT_IO_TIMEOUT, socket.connect((broker_ip, broker.port))).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                log::warn!("MQTT: TCP connect failed ({:?})", err);
                socket.abort();
                Timer::after(MQTT_RECONNECT_DELAY).await;
                continue;
            }
            Err(_) => {
                log::warn!("MQTT: TCP connect timed out");
                socket.abort();
                Timer::after(MQTT_RECONNECT_DELAY).await;
                continue;
            }
        }

        let err = run_session(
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

async fn resolve_broker_host(stack: Stack<'static>, host: &str) -> Result<IpAddress, ()> {
    if let Ok(ipv4) = host.parse::<Ipv4Addr>() {
        return Ok(IpAddress::Ipv4(ipv4));
    }

    let dns = DnsSocket::new(stack);
    match with_timeout(MQTT_IO_TIMEOUT, dns.query(host, DnsQueryType::A)).await {
        Ok(Ok(addrs)) => {
            if let Some(&addr) = addrs.first() {
                log::debug!("MQTT: resolved '{}' -> {}", host, addr);
                Ok(addr)
            } else {
                log::warn!("MQTT: DNS returned no A records for '{}'", host);
                Err(())
            }
        }
        Ok(Err(err)) => {
            log::warn!("MQTT: DNS lookup failed for '{}' ({:?})", host, err);
            Err(())
        }
        Err(_) => {
            log::warn!("MQTT: DNS lookup timed out for '{}'", host);
            Err(())
        }
    }
}

async fn run_session(
    stack: Stack<'static>,
    socket: &mut TcpSocket<'_>,
    pkt_buf: &mut [u8],
    client_id: &str,
    sensors: &'static SensorMutex,
) -> SessionError {
    let mut state = ClientStateNoQueue::new();

    // Disable MQTT v5 topic aliases so incoming PUBLISH packets always carry full topic names.
    let mut connect: Connect<'_, 1, 0> = Connect::new(
        MQTT_KEEPALIVE_SECS,
        config::MQTT_USERNAME,
        config::MQTT_PASSWORD.map(str::as_bytes),
        client_id,
        true,
        None,
        Default::default(),
    );
    let _ = connect
        .properties
        .push(ConnectProperty::TopicAliasMaximum(0.into()));

    if let Err(err) = state.connect(&connect) {
        return SessionError::State(err);
    }
    if let Err(err) = send_packet(socket, pkt_buf, connect).await {
        state.error();
        return err;
    }

    if let Err(err) = wait_for_broker_ack(socket, pkt_buf, &mut state, sensors).await {
        return err;
    }
    log::info!("MQTT: connected to broker");

    for topic in ALL_SUBSCRIPTION_TOPICS {
        let subscribe = match state.subscribe(topic, QualityOfService::Qos0) {
            Ok(pkt) => pkt,
            Err(err) => return SessionError::State(err),
        };
        if let Err(err) = send_packet(socket, pkt_buf, subscribe).await {
            state.error();
            return err;
        }
        if let Err(err) = wait_for_broker_ack(socket, pkt_buf, &mut state, sensors).await {
            return err;
        }
    }
    log::info!(
        "MQTT: subscribed to all {} topics",
        ALL_SUBSCRIPTION_TOPICS.len()
    );

    let mut last_activity = Instant::now();
    let mut ping_sent_at: Option<Instant> = None;

    loop {
        let deadline = match ping_sent_at {
            Some(sent) => sent + MQTT_IO_TIMEOUT,
            None => last_activity + MQTT_PING_INTERVAL,
        };

        // `wait_read_ready` consumes zero bytes and is cancel-safe across timer wakeups.
        match select(socket.wait_read_ready(), Timer::at(deadline)).await {
            Either::First(()) => {
                if !socket.can_recv() && !socket.may_recv() {
                    return SessionError::PeerClosed;
                }
                match receive_and_dispatch(socket, pkt_buf, &mut state, sensors).await {
                    Ok(got_ack) => {
                        last_activity = Instant::now();
                        if got_ack {
                            ping_sent_at = None;
                        }
                    }
                    Err(err) => return err,
                }
            }
            Either::Second(()) => {
                if ping_sent_at.is_some() {
                    return SessionError::Timeout;
                }
                if !stack.is_link_up() {
                    return SessionError::LinkDown;
                }
                let ping = match state.send_ping() {
                    Ok(pkt) => pkt,
                    Err(err) => return SessionError::State(err),
                };
                if let Err(err) = send_packet(socket, pkt_buf, ping).await {
                    state.error();
                    return err;
                }
                log::debug!("MQTT: sent PINGREQ");
                ping_sent_at = Some(Instant::now());
            }
        }
    }
}

async fn send_packet<P>(
    socket: &mut TcpSocket<'_>,
    pkt_buf: &mut [u8],
    packet: P,
) -> Result<(), SessionError>
where
    P: Packet + MqttPacketWrite,
{
    let mut client = PacketClient::new(ConnectionEmbedded::new(socket), pkt_buf);
    match with_timeout(MQTT_IO_TIMEOUT, client.send(packet)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(err)) => Err(SessionError::PacketWrite(err)),
        Err(_) => Err(SessionError::Timeout),
    }
}

async fn wait_for_broker_ack(
    socket: &mut TcpSocket<'_>,
    pkt_buf: &mut [u8],
    state: &mut ClientStateNoQueue,
    sensors: &'static SensorMutex,
) -> Result<(), SessionError> {
    let deadline = Instant::now() + MQTT_IO_TIMEOUT;
    while state.waiting_for_responses() {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or(SessionError::Timeout)?;
        match with_timeout(remaining, socket.wait_read_ready()).await {
            Ok(()) => {
                if !socket.can_recv() && !socket.may_recv() {
                    return Err(SessionError::PeerClosed);
                }
                receive_and_dispatch(socket, pkt_buf, state, sensors).await?;
            }
            Err(_) => return Err(SessionError::Timeout),
        }
    }
    Ok(())
}

/// Receives one complete MQTT packet and updates `state` and `sensors`.
///
/// Returns `Ok(true)` if an acknowledgement (`CONNACK`, `SUBACK`, `PINGRESP`, etc.) was handled.
async fn receive_and_dispatch(
    socket: &mut TcpSocket<'_>,
    pkt_buf: &mut [u8],
    state: &mut ClientStateNoQueue,
    sensors: &'static SensorMutex,
) -> Result<bool, SessionError> {
    enum Action {
        Ack,
        None,
        SendPuback(PacketIdentifier, PublishReasonCode),
    }

    let action = {
        let mut client = PacketClient::new(ConnectionEmbedded::new(&mut *socket), pkt_buf);
        let packet: PacketGeneric<'_, MAX_MQTT_PROPERTIES, 0, 0> =
            match with_timeout(MQTT_IO_TIMEOUT, client.receive()).await {
                Ok(Ok(pkt)) => pkt,
                Ok(Err(err)) => return Err(SessionError::PacketRead(err)),
                Err(_) => return Err(SessionError::Timeout),
            };

        let event = state.receive(packet).map_err(SessionError::State)?;
        match event {
            ClientStateReceiveEvent::Ack => Action::Ack,
            ClientStateReceiveEvent::Publish { publish } => {
                handle_publish(publish.topic_name(), publish.payload(), sensors).await;
                Action::None
            }
            ClientStateReceiveEvent::PublishAndPuback { publish, puback } => {
                handle_publish(publish.topic_name(), publish.payload(), sensors).await;
                Action::SendPuback(*puback.packet_identifier(), *puback.reason_code())
            }
            ClientStateReceiveEvent::Disconnect { disconnect } => {
                return Err(SessionError::Disconnected(*disconnect.reason_code()));
            }
            ClientStateReceiveEvent::SubscriptionGrantedBelowMaximumQos { .. }
            | ClientStateReceiveEvent::PublishedMessageHadNoMatchingSubscribers
            | ClientStateReceiveEvent::NoSubscriptionExisted => Action::None,
        }
    };

    match action {
        Action::Ack => Ok(true),
        Action::None => Ok(false),
        Action::SendPuback(id, code) => {
            let puback: Puback<'static, 0> = Puback::new(id, code, Default::default());
            send_packet(socket, pkt_buf, puback).await?;
            Ok(false)
        }
    }
}

async fn handle_publish(topic: &str, payload: &[u8], sensors: &'static SensorMutex) {
    if let Ok(text) = core::str::from_utf8(payload) {
        log::debug!("MQTT rx: topic='{}' payload='{}'", topic, text);
    } else {
        log::debug!(
            "MQTT rx: topic='{}' payload=<{} non-utf8 bytes>",
            topic,
            payload.len()
        );
    }

    let now_ms = Instant::now().as_millis();
    let (result, snapshot) = {
        let mut guard = sensors.lock().await;
        let res = guard.ingest(&TOPICS, topic, payload, now_ms);
        let snap = if matches!(res, Ok(IngestOutcome::Updated(_))) {
            Some(guard.snapshot(now_ms))
        } else {
            None
        };
        (res, snap)
    };

    match (result, snapshot) {
        (Ok(IngestOutcome::Updated(field)), Some(snap)) => match field {
            SensorField::TempOutside => {
                if let Some(val) = snap.temp_outside {
                    log::info!("MQTT: outside temperature: {:.1}°C", val);
                }
            }
            SensorField::TempInside => {
                if let Some(val) = snap.temp_inside {
                    log::info!("MQTT: inside temperature: {:.1}°C", val);
                }
            }
            SensorField::Humidity => {
                if let Some(val) = snap.humidity {
                    log::info!("MQTT: humidity: {:.0}%", val);
                }
            }
            SensorField::Illuminance => {
                if let Some(val) = snap.illuminance {
                    log::info!("MQTT: illuminance: {:.0} lx", val);
                }
            }
            SensorField::SystemDate => {
                if let Some(date) = snap.system_date {
                    log::info!(
                        "MQTT: system date: {:04}-{:02}-{:02}",
                        date.value.year,
                        date.value.month,
                        date.value.day
                    );
                }
            }
            SensorField::SystemTime => {
                if let Some(time) = snap.system_time {
                    log::info!(
                        "MQTT: system time: {:02}:{:02}:{:02}",
                        time.value.hour,
                        time.value.minute,
                        time.value.second
                    );
                }
            }
        },
        (Ok(IngestOutcome::Updated(_)), None) | (Ok(IngestOutcome::UnknownTopic), _) => {}
        (Err(err), _) => {
            log::warn!("MQTT: dropped message on '{}': {}", topic, err);
        }
    }
}
