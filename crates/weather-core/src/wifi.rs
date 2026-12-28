//! WiFi station reconnect backoff schedule and association/DHCP timeouts.

/// Maximum wait time in milliseconds for a WiFi STA association attempt before retrying.
pub const WIFI_CONNECT_TIMEOUT_MS: u64 = 10_000;

/// Maximum wait time in milliseconds for a DHCPv4 lease after association before retrying.
pub const DHCP_TIMEOUT_MS: u64 = 12_000;

/// Maximum wait time in milliseconds for a cleanup disconnect after a connect or DHCP timeout.
pub const WIFI_DISCONNECT_TIMEOUT_MS: u64 = 3_000;

/// Returns the reconnect backoff delay in milliseconds for 1-based `retry_num`.
///
/// Backoff schedule: `1 s -> 2 s -> 5 s -> 10 s` indefinitely.
#[must_use]
pub const fn reconnect_delay_ms(retry_num: u32) -> u64 {
    match retry_num {
        0 | 1 => 1_000,
        2 => 2_000,
        3 => 5_000,
        _ => 10_000,
    }
}
