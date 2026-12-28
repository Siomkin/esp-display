//! WiFi STA manager (`esp-radio`) and `embassy-net` DHCPv4/TCP/DNS runner.

use embassy_futures::select::{Either, select};
use embassy_net::{Config as NetConfig, DhcpConfig, Runner, Stack, StackResources};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use esp_hal::peripherals::WIFI;
use esp_hal::rng::Rng;
use esp_radio::wifi::{
    AuthenticationMethodConfig, Config as WifiConfig, ControllerConfig, Interface, WifiController,
    sta::StationConfig,
};
use static_cell::StaticCell;
use weather_core::wifi::{
    DHCP_TIMEOUT_MS, WIFI_CONNECT_TIMEOUT_MS, WIFI_DISCONNECT_TIMEOUT_MS, reconnect_delay_ms,
};

use crate::config;

/// Number of `embassy-net` sockets: DHCPv4 + DNS + MQTT TCP + 1 spare.
const MAX_SOCKETS: usize = 4;

/// DHCPv4 DISCOVER retry interval in seconds (overrides `smoltcp`'s 10 s default so a dropped
/// initial frame right after WPA2 association recovers quickly).
const DHCP_DISCOVER_TIMEOUT_SECS: u64 = 2;

/// Initial DHCPv4 REQUEST retry interval in seconds (overrides `smoltcp`'s 5 s default).
const DHCP_INITIAL_REQUEST_TIMEOUT_SECS: u64 = 2;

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

    let mut dhcp_cfg = DhcpConfig::default();
    dhcp_cfg.retry_config.discover_timeout =
        core::time::Duration::from_secs(DHCP_DISCOVER_TIMEOUT_SECS).into();
    dhcp_cfg.retry_config.initial_request_timeout =
        core::time::Duration::from_secs(DHCP_INITIAL_REQUEST_TIMEOUT_SECS).into();

    let resources = NET_RESOURCES.init(StackResources::new());
    let (stack, runner) =
        embassy_net::new(sta_interface, NetConfig::dhcpv4(dhcp_cfg), resources, seed);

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

        match with_timeout(
            Duration::from_millis(WIFI_CONNECT_TIMEOUT_MS),
            controller.connect_async(),
        )
        .await
        {
            Ok(Ok(info)) => {
                log::info!(
                    "WiFi: associated (ch={}, auth={:?}, t={} ms)",
                    info.channel,
                    info.authmode,
                    Instant::now().as_millis()
                );

                match with_timeout(
                    Duration::from_millis(DHCP_TIMEOUT_MS),
                    select(
                        stack.wait_config_up(),
                        controller.wait_for_disconnect_async(),
                    ),
                )
                .await
                {
                    Ok(Either::First(())) => {
                        retry_count = 0;
                        if let Some(cfg) = stack.config_v4() {
                            log::info!(
                                "WiFi: acquired IPv4 {} (t={} ms)",
                                cfg.address,
                                Instant::now().as_millis()
                            );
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
                    Ok(Either::Second(res)) => match res {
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
                    Err(_) => {
                        log::warn!("WiFi: DHCPv4 lease timed out; disconnecting to retry");
                        let _ = with_timeout(
                            Duration::from_millis(WIFI_DISCONNECT_TIMEOUT_MS),
                            controller.disconnect_async(),
                        )
                        .await;
                    }
                }
            }
            Ok(Err(err)) => {
                log::warn!("WiFi: connect attempt failed ({:?})", err);
            }
            Err(_) => {
                log::warn!(
                    "WiFi: connect attempt timed out after {} ms; disconnecting to retry",
                    WIFI_CONNECT_TIMEOUT_MS
                );
                let _ = with_timeout(
                    Duration::from_millis(WIFI_DISCONNECT_TIMEOUT_MS),
                    controller.disconnect_async(),
                )
                .await;
            }
        }

        retry_count = retry_count.saturating_add(1);
        let delay = Duration::from_millis(reconnect_delay_ms(retry_count));
        log::info!("WiFi: retry {} in {} ms", retry_count, delay.as_millis());
        Timer::after(delay).await;
    }
}
