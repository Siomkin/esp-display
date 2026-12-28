//! WiFi station reconnect backoff schedule.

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
}
