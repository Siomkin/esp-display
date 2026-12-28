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
