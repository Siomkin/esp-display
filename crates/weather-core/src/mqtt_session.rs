//! Pure `no_std` MQTT 5.0 keepalive scheduling and bounded I/O deadline helpers.
//!
//! Per MQTT 5.0 §3.1.2.10, keepalive measures the maximum interval between packets
//! **sent** by the client (`CONNECT`, `SUBSCRIBE`, `PUBACK`, `PINGREQ`). Inbound
//! `PUBLISH` packets MUST NOT postpone outbound `PINGREQ` transmission.

/// Next keepalive scheduling action returned by [`KeepAlive::poll`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionAction {
    /// Keepalive is disabled (`ServerKeepAlive(0)`) and no ping is in flight;
    /// wait for inbound traffic without arming a keepalive timer.
    WaitIndefinitely,
    /// Wait until the given monotonic millisecond timestamp, then re-poll.
    WaitUntil(u64),
    /// Outbound silence interval elapsed; transmit `PINGREQ` and call [`KeepAlive::on_ping_sent`].
    SendPing,
    /// An in-flight `PINGREQ` was not answered before the response timeout; reconnect.
    Reconnect,
}

/// Tracks MQTT 5.0 outbound-only keepalive timing and broker `ServerKeepAlive` overrides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeepAlive {
    keepalive_secs: u16,
    ping_timeout_ms: u64,
    last_outbound_ms: u64,
    ping_sent_at_ms: Option<u64>,
}

impl KeepAlive {
    /// Creates a new tracker initialized at `now_ms` with the requested keepalive interval
    /// (in seconds) and bounded `PINGRESP` timeout (in milliseconds).
    #[must_use]
    pub const fn new(keepalive_secs: u16, ping_timeout_ms: u64, now_ms: u64) -> Self {
        Self {
            keepalive_secs,
            ping_timeout_ms,
            last_outbound_ms: now_ms,
            ping_sent_at_ms: None,
        }
    }

    /// Applies an MQTT 5.0 `CONNACK` `ServerKeepAlive` override.
    ///
    /// A value of `0` disables keepalive pings cleanly (per MQTT 5.0 §3.1.2.10).
    pub fn apply_server_keepalive(&mut self, server_keepalive_secs: u16) {
        self.keepalive_secs = server_keepalive_secs;
    }

    /// Returns the effective keepalive interval in seconds (`0` means disabled).
    #[must_use]
    pub const fn keepalive_secs(&self) -> u16 {
        self.keepalive_secs
    }

    /// Returns the outbound `PINGREQ` cadence in milliseconds (`max(1, keepalive / 2)` seconds),
    /// or `None` when keepalive is disabled (`0`).
    #[must_use]
    pub const fn ping_interval_ms(&self) -> Option<u64> {
        if self.keepalive_secs == 0 {
            return None;
        }
        let half_secs = self.keepalive_secs / 2;
        let secs = if half_secs == 0 { 1 } else { half_secs };
        Some((secs as u64) * 1_000)
    }

    /// Records that the client transmitted an MQTT packet (`CONNECT`, `SUBSCRIBE`, `PUBACK`, etc.).
    ///
    /// Call this **only** on outbound transmissions, never on inbound `PUBLISH` packets.
    pub fn on_outbound(&mut self, now_ms: u64) {
        self.last_outbound_ms = now_ms;
    }

    /// Records that the client transmitted a `PINGREQ` at `now_ms`.
    pub fn on_ping_sent(&mut self, now_ms: u64) {
        self.last_outbound_ms = now_ms;
        self.ping_sent_at_ms = Some(now_ms);
    }

    /// Records receipt of a `PINGRESP`, clearing the in-flight ping deadline.
    pub fn on_pingresp(&mut self) {
        self.ping_sent_at_ms = None;
    }

    /// Returns `true` while a `PINGREQ` is awaiting its `PINGRESP`.
    #[must_use]
    pub const fn is_ping_pending(&self) -> bool {
        self.ping_sent_at_ms.is_some()
    }

    /// Evaluates the next keepalive action at monotonic timestamp `now_ms`.
    #[must_use]
    pub const fn poll(&self, now_ms: u64) -> SessionAction {
        if let Some(sent_ms) = self.ping_sent_at_ms {
            let timeout_at = sent_ms.saturating_add(self.ping_timeout_ms);
            if now_ms >= timeout_at {
                SessionAction::Reconnect
            } else {
                SessionAction::WaitUntil(timeout_at)
            }
        } else if let Some(interval_ms) = self.ping_interval_ms() {
            let next_ping_at = self.last_outbound_ms.saturating_add(interval_ms);
            if now_ms >= next_ping_at {
                SessionAction::SendPing
            } else {
                SessionAction::WaitUntil(next_ping_at)
            }
        } else {
            SessionAction::WaitIndefinitely
        }
    }
}

/// Single absolute monotonic deadline (in milliseconds) shared across a multi-step I/O
/// exchange so total wall-clock wait time never exceeds the configured timeout budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Deadline {
    deadline_ms: u64,
}

impl Deadline {
    /// Creates an absolute deadline `timeout_ms` milliseconds after `now_ms`.
    #[must_use]
    pub const fn after(now_ms: u64, timeout_ms: u64) -> Self {
        Self {
            deadline_ms: now_ms.saturating_add(timeout_ms),
        }
    }

    /// Returns the absolute monotonic deadline timestamp in milliseconds.
    #[must_use]
    pub const fn at_ms(self) -> u64 {
        self.deadline_ms
    }

    /// Returns the remaining milliseconds before this deadline expires, or `None` once
    /// `now_ms >= self.at_ms()`.
    #[must_use]
    pub const fn remaining_ms(self, now_ms: u64) -> Option<u64> {
        match self.deadline_ms.checked_sub(now_ms) {
            Some(rem) if rem > 0 => Some(rem),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continuous_inbound_qos0_traffic_over_hours_never_postpones_pingreq() {
        // 30s keepalive -> 15s ping interval, 10s ping timeout.
        let mut ka = KeepAlive::new(30, 10_000, 1_000);
        // Client sends CONNECT at t=1_000ms and final SUBSCRIBE at t=2_000ms.
        ka.on_outbound(2_000);

        // Simulate 4 full hours (14,400 seconds) of continuous 1 Hz inbound QoS 0 PUBLISH
        // messages with ZERO outbound client traffic other than keepalive PINGREQ.
        let mut pings_sent = 0_u32;
        let mut now_ms = 2_000_u64;
        let end_ms = now_ms + 4 * 60 * 60 * 1_000;

        while now_ms < end_ms {
            // Inbound QoS 0 PUBLISH arrives every 1 second; caller does NOT call on_outbound.
            now_ms += 1_000;

            match ka.poll(now_ms) {
                SessionAction::WaitUntil(next) => {
                    assert!(
                        next > now_ms,
                        "WaitUntil must be in the future at t={now_ms}"
                    );
                }
                SessionAction::SendPing => {
                    ka.on_ping_sent(now_ms);
                    pings_sent += 1;
                    assert!(ka.is_ping_pending());
                    // Next action while awaiting PINGRESP is WaitUntil(now_ms + 10_000).
                    assert_eq!(ka.poll(now_ms), SessionAction::WaitUntil(now_ms + 10_000));
                    // Broker replies with PINGRESP 150ms later; inbound publishes never cancel it.
                    assert_eq!(
                        ka.poll(now_ms + 150),
                        SessionAction::WaitUntil(now_ms + 10_000)
                    );
                    ka.on_pingresp();
                    assert!(!ka.is_ping_pending());
                }
                SessionAction::Reconnect => panic!("unexpected reconnect at t={now_ms}"),
                SessionAction::WaitIndefinitely => panic!("keepalive should be active"),
            }
        }

        // 4 hours / 15 seconds = exactly 960 PINGREQ exchanges.
        assert_eq!(pings_sent, (4 * 3600) / 15);
    }

    #[test]
    fn outbound_puback_resets_keepalive_timer() {
        let mut ka = KeepAlive::new(30, 10_000, 0);
        assert_eq!(ka.poll(14_000), SessionAction::WaitUntil(15_000));

        // Sending a PUBACK at t=14_000ms counts as client outbound traffic.
        ka.on_outbound(14_000);
        assert_eq!(ka.poll(15_000), SessionAction::WaitUntil(29_000));
        assert_eq!(ka.poll(28_999), SessionAction::WaitUntil(29_000));
        assert_eq!(ka.poll(29_000), SessionAction::SendPing);
    }

    #[test]
    fn missing_pingresp_triggers_reconnect_at_exact_timeout() {
        let mut ka = KeepAlive::new(30, 10_000, 1_000);
        assert_eq!(ka.poll(16_000), SessionAction::SendPing);
        ka.on_ping_sent(16_000);

        assert_eq!(ka.poll(25_999), SessionAction::WaitUntil(26_000));
        assert_eq!(ka.poll(26_000), SessionAction::Reconnect);
        assert_eq!(ka.poll(30_000), SessionAction::Reconnect);
    }

    #[test]
    fn server_keepalive_override_scales_clamps_and_disables_cleanly() {
        let mut ka = KeepAlive::new(30, 10_000, 0);
        assert_eq!(ka.ping_interval_ms(), Some(15_000));

        // Broker lowers keepalive to 10s -> ping every 5s.
        ka.apply_server_keepalive(10);
        assert_eq!(ka.keepalive_secs(), 10);
        assert_eq!(ka.ping_interval_ms(), Some(5_000));
        assert_eq!(ka.poll(4_999), SessionAction::WaitUntil(5_000));
        assert_eq!(ka.poll(5_000), SessionAction::SendPing);

        // Broker sets minimum non-zero keepalive 1s -> clamped to max(1, 1/2) = 1s.
        ka.apply_server_keepalive(1);
        assert_eq!(ka.ping_interval_ms(), Some(1_000));
        assert_eq!(ka.poll(999), SessionAction::WaitUntil(1_000));
        assert_eq!(ka.poll(1_000), SessionAction::SendPing);

        // Broker disables keepalive with 0 -> WaitIndefinitely.
        ka.apply_server_keepalive(0);
        assert_eq!(ka.keepalive_secs(), 0);
        assert_eq!(ka.ping_interval_ms(), None);
        assert_eq!(ka.poll(0), SessionAction::WaitIndefinitely);
        assert_eq!(ka.poll(1_000_000), SessionAction::WaitIndefinitely);
    }

    #[test]
    fn single_absolute_deadline_strictly_bounds_multi_step_ack_wait() {
        // Wait starts at t=5_000ms with a 10s total budget (deadline = 15_000ms).
        let deadline = Deadline::after(5_000, 10_000);
        assert_eq!(deadline.at_ms(), 15_000);

        // Step 1: wait_read_ready takes 9_000ms -> 1_000ms left for receive().
        assert_eq!(deadline.remaining_ms(5_000), Some(10_000));
        assert_eq!(deadline.remaining_ms(14_000), Some(1_000));

        // Step 2: interleaved PUBLISH received at 14_600ms -> 400ms left for PUBACK send().
        assert_eq!(deadline.remaining_ms(14_600), Some(400));

        // Step 3: at 15_000ms (or beyond) -> expired (None), never extends to 19s.
        assert_eq!(deadline.remaining_ms(15_000), None);
        assert_eq!(deadline.remaining_ms(15_001), None);
    }
}
