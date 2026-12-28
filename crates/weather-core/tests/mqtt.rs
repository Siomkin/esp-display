use weather_core::mqtt::session::*;
use weather_core::mqtt::*;

#[test]
fn parses_ip_and_hostname_with_default_and_custom_ports() {
    assert_eq!(
        parse_broker_uri("mqtt://192.168.1.100"),
        Ok(BrokerUri {
            host: "192.168.1.100",
            port: 1883,
        })
    );
    assert_eq!(
        parse_broker_uri("mqtt://192.168.1.100:1883"),
        Ok(BrokerUri {
            host: "192.168.1.100",
            port: 1883,
        })
    );
    assert_eq!(
        parse_broker_uri("mqtt://broker.local:8883"),
        Ok(BrokerUri {
            host: "broker.local",
            port: 8883,
        })
    );
    assert_eq!(
        parse_broker_uri("mqtt://my-mqtt-01.example.com:65535"),
        Ok(BrokerUri {
            host: "my-mqtt-01.example.com",
            port: 65535,
        })
    );
}

#[test]
fn rejects_invalid_uris() {
    assert_eq!(
        parse_broker_uri("mqtts://broker.local:8883"),
        Err(UriError::InvalidScheme)
    );
    assert_eq!(
        parse_broker_uri("http://broker.local:1883"),
        Err(UriError::InvalidScheme)
    );
    assert_eq!(
        parse_broker_uri("broker.local:1883"),
        Err(UriError::InvalidScheme)
    );
    assert_eq!(parse_broker_uri("mqtt://"), Err(UriError::EmptyHost));
    assert_eq!(parse_broker_uri("mqtt://:1883"), Err(UriError::EmptyHost));
    assert_eq!(
        parse_broker_uri("mqtt://broker.local:"),
        Err(UriError::InvalidPort)
    );
    assert_eq!(
        parse_broker_uri("mqtt://broker.local:0"),
        Err(UriError::InvalidPort)
    );
    assert_eq!(
        parse_broker_uri("mqtt://broker.local:65536"),
        Err(UriError::InvalidPort)
    );
    assert_eq!(
        parse_broker_uri("mqtt://broker.local:abc"),
        Err(UriError::InvalidPort)
    );
    assert_eq!(
        parse_broker_uri("mqtt://broker.local:+1883"),
        Err(UriError::InvalidPort)
    );
    assert_eq!(
        parse_broker_uri("mqtt://broker.local:1883:1884"),
        Err(UriError::InvalidPort)
    );
    assert_eq!(
        parse_broker_uri("mqtt://broker.local/path"),
        Err(UriError::InvalidSyntax)
    );
    assert_eq!(
        parse_broker_uri("mqtt://user:pass@broker.local"),
        Err(UriError::InvalidSyntax)
    );
    assert_eq!(
        parse_broker_uri("mqtt://broker local:1883"),
        Err(UriError::InvalidSyntax)
    );
    assert_eq!(
        parse_broker_uri("mqtt://bad..host"),
        Err(UriError::InvalidHost)
    );
    assert_eq!(
        parse_broker_uri("mqtt://-badhost"),
        Err(UriError::InvalidHost)
    );
    assert_eq!(
        parse_broker_uri("mqtt://badhost-"),
        Err(UriError::InvalidHost)
    );
    assert_eq!(
        parse_broker_uri("mqtt://a.-b.local"),
        Err(UriError::InvalidHost)
    );
    assert_eq!(
        parse_broker_uri("mqtt://a-.b.local"),
        Err(UriError::InvalidHost)
    );
    assert_eq!(
        parse_broker_uri("mqtt://broker.local."),
        Err(UriError::InvalidHost)
    );
}

#[test]
fn formats_unique_mac_suffixed_client_ids() {
    let board_a = format_client_id("wirenboard", [0xAA, 0xBB, 0xCC, 0x01, 0x0A, 0xFF]).unwrap();
    let board_b = format_client_id("wirenboard", [0xAA, 0xBB, 0xCC, 0x01, 0x0A, 0xFE]).unwrap();
    assert_eq!(board_a, "wirenboard-010aff");
    assert_eq!(board_b, "wirenboard-010afe");
    assert_ne!(board_a, board_b);

    assert_eq!(
        format_client_id("", [0; 6]),
        Err(ClientIdError::EmptyPrefix)
    );

    let max_prefix = "x".repeat(MAX_CLIENT_ID_PREFIX_LEN);
    assert_eq!(
        format_client_id(&max_prefix, [0, 0, 0, 0x12, 0x34, 0x56])
            .unwrap()
            .len(),
        MAX_CLIENT_ID_LEN
    );

    let too_long = "x".repeat(MAX_CLIENT_ID_PREFIX_LEN + 1);
    assert_eq!(
        format_client_id(&too_long, [0; 6]),
        Err(ClientIdError::PrefixTooLong {
            max_len: MAX_CLIENT_ID_PREFIX_LEN,
        })
    );
}

#[test]
fn normalizes_optional_credentials() {
    assert_eq!(normalize_credential(""), None);
    assert_eq!(normalize_credential("user"), Some("user"));
}

#[test]
fn enforces_rfc1035_dns_label_and_hostname_length_limits() {
    // 63-byte single label accepted; 64-byte label rejected.
    let label_63 = "a".repeat(MAX_DNS_LABEL_LEN);
    let label_64 = "a".repeat(MAX_DNS_LABEL_LEN + 1);
    assert!(parse_broker_uri(&format!("mqtt://{label_63}.local")).is_ok());
    assert_eq!(
        parse_broker_uri(&format!("mqtt://{label_64}.local")),
        Err(UriError::InvalidHost)
    );

    // 253-byte hostname (63 + 1 + 63 + 1 + 63 + 1 + 61 = 253) accepted; 254 rejected.
    let label_61 = "b".repeat(61);
    let label_62 = "b".repeat(62);
    let host_253 = format!("{label_63}.{label_63}.{label_63}.{label_61}");
    let host_254 = format!("{label_63}.{label_63}.{label_63}.{label_62}");
    assert_eq!(host_253.len(), MAX_HOSTNAME_LEN);
    assert_eq!(host_254.len(), MAX_HOSTNAME_LEN + 1);

    assert!(parse_broker_uri(&format!("mqtt://{host_253}:1883")).is_ok());
    assert_eq!(
        parse_broker_uri(&format!("mqtt://{host_254}:1883")),
        Err(UriError::InvalidHost)
    );
}

#[test]
fn computes_exact_mqtt_v5_connect_packet_wire_length() {
    // Anonymous: remaining = 10 + 9 + (2 + 10 + 7) = 38 (<= 127 -> 1B varint) -> total = 40.
    assert_eq!(connect_packet_len(10, None, None), 40);

    // With username (4B) and password (4B):
    // remaining = 19 + (2 + 10 + 7) + (2 + 4) + (2 + 4) = 50 -> total = 52.
    assert_eq!(connect_packet_len(10, Some(4), Some(4)), 52);

    // Varint boundary: remaining = 127 -> 1B varint (total 129); remaining = 128 -> 2B varint (total 131).
    // remaining = 19 + (2 + 1 + 7) + (2 + user_len) = 31 + user_len.
    assert_eq!(connect_packet_len(1, Some(96), None), 129);
    assert_eq!(connect_packet_len(1, Some(97), None), 131);
}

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
