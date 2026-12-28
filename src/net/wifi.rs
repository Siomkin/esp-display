//! WiFi STA manager (`esp-radio`) and `embassy-net` DHCPv4/TCP/DNS runner.

use embassy_futures::select::{Either, select};
use embassy_net::{Config as NetConfig, Runner, Stack, StackResources};
use embassy_time::{Duration, Timer};
use esp_hal::peripherals::WIFI;
use esp_hal::rng::Rng;
use esp_radio::wifi::{
    AuthenticationMethodConfig, Config as WifiConfig, ControllerConfig, Interface, WifiController,
    sta::StationConfig,
};
use static_cell::StaticCell;

use crate::config;

/// Number of `embassy-net` sockets: DHCPv4 + DNS + MQTT TCP + 1 spare.
const MAX_SOCKETS: usize = 4;

static NET_RESOURCES: StaticCell<StackResources<MAX_SOCKETS>> = StaticCell::new();

/// Initialized WiFi controller, network stack, runner, and station MAC address.
pub struct WifiStack {
    /// WiFi controller driven by [`wifi_task`].
    pub controller: WifiController<'static>,
    /// Copyable network stack handle shared with [`wifi_task`] and `mqtt_task`.
    pub stack: Stack<'static>,
    /// Network packet runner driven by [`net_task`].
    pub runner: Runner<'static, Interface>,
    /// 6-byte WiFi station MAC address.
    pub sta_mac: [u8; 6],
}

/// Initializes the ESP32-C6 WiFi STA radio and `embassy-net` DHCPv4 stack.
///
/// WiFi connection happens asynchronously in [`wifi_task`], so this function returns
/// without blocking on AP availability.
///
/// # Panics
///
/// Panics if the radio driver fails to initialize or if the compile-time WiFi SSID
/// or password exceeds IEEE 802.11 length limits.
pub fn init(wifi_peripheral: WIFI<'static>) -> WifiStack {
    let mut controller = WifiController::new(wifi_peripheral, ControllerConfig::default())
        .expect("failed to initialize WiFi controller");

    let authentication = if config::WIFI_PASSWORD.is_empty() {
        AuthenticationMethodConfig::Open
    } else {
        AuthenticationMethodConfig::Wpa2Personal(
            config::WIFI_PASSWORD
                .try_into()
                .expect("WIFI_PASSWORD exceeds 64-byte WPA2 limit"),
        )
    };

    let sta_config = StationConfig::default()
        .with_ssid(
            config::WIFI_SSID
                .try_into()
                .expect("WIFI_SSID exceeds 32-byte limit"),
        )
        .with_authentication(authentication);

    controller
        .set_config(&WifiConfig::Station(sta_config))
        .expect("failed to configure WiFi station mode");

    let sta_interface = Interface::station();
    let sta_mac = sta_interface.mac_address();

    let rng = Rng::new();
    let seed = (u64::from(rng.random()) << 32) | u64::from(rng.random());

    let resources = NET_RESOURCES.init(StackResources::new());
    let (stack, runner) = embassy_net::new(
        sta_interface,
        NetConfig::dhcpv4(Default::default()),
        resources,
        seed,
    );

    log::info!(
        "WiFi: initialized STA MAC={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        sta_mac[0],
        sta_mac[1],
        sta_mac[2],
        sta_mac[3],
        sta_mac[4],
        sta_mac[5]
    );

    WifiStack {
        controller,
        stack,
        runner,
        sta_mac,
    }
}

/// Runs the `embassy-net` packet processing loop indefinitely.
#[embassy_executor::task]
pub async fn net_task(mut runner: Runner<'static, Interface>) -> ! {
    runner.run().await
}

/// Maintains the WiFi STA association forever with exponential backoff (`1s -> 2s -> 5s -> 10s`).
#[embassy_executor::task]
pub async fn wifi_task(mut controller: WifiController<'static>, stack: Stack<'static>) -> ! {
    let mut retry_count: u32 = 0;

    loop {
        log::info!("WiFi: connecting to SSID '{}'...", config::WIFI_SSID);

        match controller.connect_async().await {
            Ok(info) => {
                log::info!(
                    "WiFi: associated (ch={}, auth={:?})",
                    info.channel,
                    info.authmode
                );

                match select(
                    stack.wait_config_up(),
                    controller.wait_for_disconnect_async(),
                )
                .await
                {
                    Either::First(()) => {
                        retry_count = 0;
                        if let Some(cfg) = stack.config_v4() {
                            log::info!("WiFi: acquired IPv4 {}", cfg.address);
                        }

                        match controller.wait_for_disconnect_async().await {
                            Ok(disc) => {
                                log::warn!("WiFi: disconnected from AP (reason={:?})", disc.reason);
                            }
                            Err(err) => {
                                log::warn!("WiFi: connection lost ({:?})", err);
                            }
                        }
                    }
                    Either::Second(res) => match res {
                        Ok(disc) => {
                            log::warn!(
                                "WiFi: disconnected before IPv4 lease (reason={:?})",
                                disc.reason
                            );
                        }
                        Err(err) => {
                            log::warn!("WiFi: disconnect wait error ({:?})", err);
                        }
                    },
                }
            }
            Err(err) => {
                log::warn!("WiFi: connect attempt failed ({:?})", err);
            }
        }

        retry_count = retry_count.saturating_add(1);
        let delay = reconnect_delay(retry_count);
        log::info!("WiFi: retry {} in {} ms", retry_count, delay.as_millis());
        Timer::after(delay).await;
    }
}

/// Backoff schedule matching `wifi_connect.c`: 1s, 2s, 5s, then 10s indefinitely.
const fn reconnect_delay(retry_num: u32) -> Duration {
    match retry_num {
        0 | 1 => Duration::from_secs(1),
        2 => Duration::from_secs(2),
        3 => Duration::from_secs(5),
        _ => Duration::from_secs(10),
    }
}
