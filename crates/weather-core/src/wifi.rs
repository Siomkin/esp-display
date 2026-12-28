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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_schedule_caps_at_ten_seconds() {
        let expected: [(u32, u64); 12] = [
            (0, 1_000),
            (1, 1_000),
            (2, 2_000),
            (3, 5_000),
            (4, 10_000),
            (5, 10_000),
            (6, 10_000),
            (7, 10_000),
            (8, 10_000),
            (9, 10_000),
            (10, 10_000),
            (u32::MAX, 10_000),
        ];

        for (retry_num, delay_ms) in expected {
            assert_eq!(
                reconnect_delay_ms(retry_num),
                delay_ms,
                "unexpected delay for retry_num={retry_num}"
            );
        }
    }

    #[test]
    fn wifi_timeouts_are_positive_and_bounded() {
        const MAX_CONNECT_OR_DHCP_MS: u64 = 60_000;
        const MAX_DISCONNECT_MS: u64 = 10_000;

        const {
            assert!(WIFI_CONNECT_TIMEOUT_MS >= 1_000);
            assert!(WIFI_CONNECT_TIMEOUT_MS <= MAX_CONNECT_OR_DHCP_MS);
            assert!(DHCP_TIMEOUT_MS >= 1_000);
            assert!(DHCP_TIMEOUT_MS <= MAX_CONNECT_OR_DHCP_MS);
            assert!(WIFI_DISCONNECT_TIMEOUT_MS >= 500);
            assert!(WIFI_DISCONNECT_TIMEOUT_MS <= MAX_DISCONNECT_MS);
            assert!(WIFI_DISCONNECT_TIMEOUT_MS < WIFI_CONNECT_TIMEOUT_MS);
            assert!(WIFI_DISCONNECT_TIMEOUT_MS < DHCP_TIMEOUT_MS);
        }

        // Verify exact configured values so accidental regressions fail tests.
        assert_eq!(WIFI_CONNECT_TIMEOUT_MS, 10_000);
        assert_eq!(DHCP_TIMEOUT_MS, 12_000);
        assert_eq!(WIFI_DISCONNECT_TIMEOUT_MS, 3_000);
    }
}
