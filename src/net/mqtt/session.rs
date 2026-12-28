//! MQTT 5.0 session protocol adapter, keepalive loop, and sensor publish ingestion.

use embassy_futures::select::{Either, select};
use embassy_net::Stack;
use embassy_net::tcp::TcpSocket;
use embassy_time::{Instant, Timer, with_timeout};
use mountain_mqtt::client_state::{ClientState, ClientStateNoQueue, ClientStateReceiveEvent};
use mountain_mqtt::data::packet_identifier::PacketIdentifier;
use mountain_mqtt::data::property::{ConnackProperty, ConnectProperty, Property};
use mountain_mqtt::data::quality_of_service::QualityOfService;
use mountain_mqtt::data::reason_code::PublishReasonCode;
use mountain_mqtt::embedded_io_async::ConnectionEmbedded;
use mountain_mqtt::packet_client::PacketClient;
use mountain_mqtt::packets::connect::Connect;
use mountain_mqtt::packets::packet_generic::PacketGeneric;
use mountain_mqtt::packets::puback::Puback;
use weather_core::mqtt::{DEFAULT_MQTT_KEEPALIVE_SECS, MQTT_PACKET_BUF_SIZE};
use weather_core::mqtt_session::{Deadline, KeepAlive, SessionAction};
use weather_core::sensors::{IngestOutcome, IngestedValue, SensorField};

use super::transport::{
    SessionError, remaining_duration, send_packet, wait_read_or_eof, wait_read_ready_until,
};
use super::{ALL_SUBSCRIPTION_TOPICS, MQTT_IO_TIMEOUT_MS, TOPICS};
use crate::config;
use crate::state::SharedSensors;

/// Maximum number of MQTT v5 properties decoded per incoming packet (e.g. Mosquitto CONNACK).
const MAX_MQTT_PROPERTIES: usize = 16;

/// Outcome of receiving and dispatching one complete MQTT 5.0 packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DispatchEvent {
    /// Broker accepted `CONNECT` with `CONNACK`, optionally overriding keepalive.
    Connected { server_keepalive: Option<u16> },
    /// Broker acknowledged a `SUBSCRIBE` request with `SUBACK`.
    Suback,
    /// Broker answered an in-flight `PINGREQ` with `PINGRESP`.
    Pingresp,
    /// Inbound QoS 0 `PUBLISH` was dispatched (no outbound packet transmitted).
    Publish,
    /// Inbound QoS 1 `PUBLISH` was dispatched and its `PUBACK` was transmitted.
    PublishAndPubackSent,
    /// Any other non-fatal broker event handled by `ClientState`.
    Other,
}

/// Runs a single MQTT 5.0 session over an established TCP socket until an error occurs.
pub(super) async fn run_session(
    stack: Stack<'static>,
    socket: &mut TcpSocket<'_>,
    pkt_buf: &mut [u8],
    client_id: &str,
    sensors: &'static SharedSensors,
) -> SessionError {
    let mut state = ClientStateNoQueue::new();

    // Advertise two MQTT 5.0 CONNECT properties:
    // 1. `TopicAliasMaximum(0)`: incoming PUBLISH packets always carry full topic names.
    // 2. `MaximumPacketSize(MQTT_PACKET_BUF_SIZE)`: per MQTT 5.0 §3.1.2.11.4, compliant
    //    brokers MUST NOT transmit packets exceeding our scratch buffer (oversized publishes
    //    are discarded by the broker rather than breaking the session).
    //
    // Note: if a non-compliant broker ignores `MaximumPacketSize`, `mountain-mqtt`'s
    // `PacketClient::receive()` returns `PacketReadError::PacketTooLargeForBuffer` after
    // reading the fixed header and remaining-length bytes without draining the packet body,
    // and does not expose the unread byte count in its public API. Closing and reconnecting
    // is therefore required on `PacketTooLargeForBuffer` so the TCP stream never desyncs.
    let mut connect: Connect<'_, 2, 0> = Connect::new(
        DEFAULT_MQTT_KEEPALIVE_SECS,
        config::MQTT_USERNAME,
        config::MQTT_PASSWORD.map(str::as_bytes),
        client_id,
        true,
        None,
        Default::default(),
    );
    connect
        .properties
        .push(ConnectProperty::TopicAliasMaximum(0.into()))
        .expect("Connect property capacity is 2");
    connect
        .properties
        .push(ConnectProperty::MaximumPacketSize(
            (MQTT_PACKET_BUF_SIZE as u32).into(),
        ))
        .expect("Connect property capacity is 2");

    let mut keepalive = KeepAlive::new(
        DEFAULT_MQTT_KEEPALIVE_SECS,
        MQTT_IO_TIMEOUT_MS,
        Instant::now().as_millis(),
    );

    if let Err(err) = state.connect(&connect) {
        return SessionError::State(err);
    }
    let connect_deadline = Deadline::after(Instant::now().as_millis(), MQTT_IO_TIMEOUT_MS);
    if let Err(err) = send_packet(socket, pkt_buf, connect, connect_deadline).await {
        state.error();
        return err;
    }
    keepalive.on_outbound(Instant::now().as_millis());

    let connack_deadline = Deadline::after(Instant::now().as_millis(), MQTT_IO_TIMEOUT_MS);
    let server_keepalive = match wait_for_broker_ack(
        socket,
        pkt_buf,
        &mut state,
        &mut keepalive,
        sensors,
        connack_deadline,
    )
    .await
    {
        Ok(ka) => ka,
        Err(err) => return err,
    };

    let connected_ms = Instant::now().as_millis();
    if let Some(secs) = server_keepalive {
        keepalive.apply_server_keepalive(secs);
        log::info!(
            "MQTT: connected to broker (server keepalive override={}s, t={} ms)",
            secs,
            connected_ms
        );
    } else {
        log::info!(
            "MQTT: connected to broker (keepalive={}s, t={} ms)",
            keepalive.keepalive_secs(),
            connected_ms
        );
    }

    for topic in ALL_SUBSCRIPTION_TOPICS {
        let subscribe = match state.subscribe(topic, QualityOfService::Qos0) {
            Ok(pkt) => pkt,
            Err(err) => return SessionError::State(err),
        };
        let sub_deadline = Deadline::after(Instant::now().as_millis(), MQTT_IO_TIMEOUT_MS);
        if let Err(err) = send_packet(socket, pkt_buf, subscribe, sub_deadline).await {
            state.error();
            return err;
        }
        keepalive.on_outbound(Instant::now().as_millis());

        let ack_deadline = Deadline::after(Instant::now().as_millis(), MQTT_IO_TIMEOUT_MS);
        if let Err(err) = wait_for_broker_ack(
            socket,
            pkt_buf,
            &mut state,
            &mut keepalive,
            sensors,
            ack_deadline,
        )
        .await
        {
            return err;
        }
    }
    log::info!(
        "MQTT: subscribed to all {} topics (t={} ms)",
        ALL_SUBSCRIPTION_TOPICS.len(),
        Instant::now().as_millis()
    );

    loop {
        // Evaluate keepalive policy before awaiting `select` so continuous inbound traffic
        // can never starve outbound `PINGREQ` transmission or `PINGRESP` timeout detection.
        let now_ms = Instant::now().as_millis();
        let next_deadline = match keepalive.poll(now_ms) {
            SessionAction::Reconnect => return SessionError::Timeout,
            SessionAction::SendPing => {
                if !stack.is_link_up() {
                    return SessionError::LinkDown;
                }
                let ping = match state.send_ping() {
                    Ok(pkt) => pkt,
                    Err(err) => return SessionError::State(err),
                };
                let ping_deadline = Deadline::after(Instant::now().as_millis(), MQTT_IO_TIMEOUT_MS);
                if let Err(err) = send_packet(socket, pkt_buf, ping, ping_deadline).await {
                    state.error();
                    return err;
                }
                log::debug!("MQTT: sent PINGREQ");
                keepalive.on_ping_sent(Instant::now().as_millis());
                continue;
            }
            SessionAction::WaitUntil(deadline_ms) => Some(Instant::from_millis(deadline_ms)),
            SessionAction::WaitIndefinitely => None,
        };

        let next_timer = async {
            match next_deadline {
                Some(deadline) => Timer::at(deadline).await,
                None => core::future::pending::<()>().await,
            }
        };

        // `wait_read_or_eof` consumes zero bytes, is cancel-safe across timer wakeups,
        // and wakes immediately on peer `FIN`/`RST` even when `ServerKeepAlive(0)` is active.
        match select(wait_read_or_eof(socket), next_timer).await {
            Either::First(Ok(())) => {
                let io_deadline = Deadline::after(Instant::now().as_millis(), MQTT_IO_TIMEOUT_MS);
                match receive_and_dispatch(socket, pkt_buf, &mut state, sensors, io_deadline).await
                {
                    Ok(DispatchEvent::Pingresp) => {
                        keepalive.on_pingresp();
                    }
                    Ok(DispatchEvent::PublishAndPubackSent) => {
                        keepalive.on_outbound(Instant::now().as_millis());
                    }
                    Ok(
                        DispatchEvent::Publish
                        | DispatchEvent::Connected { .. }
                        | DispatchEvent::Suback
                        | DispatchEvent::Other,
                    ) => {
                        // Inbound packets MUST NOT reset the outbound keepalive timer (MQTT 5.0 §3.1.2.10).
                    }
                    Err(err) => return err,
                }
            }
            Either::First(Err(err)) => return err,
            Either::Second(()) => {
                // Re-evaluate `keepalive.poll` at top of loop to send PINGREQ or reconnect.
            }
        }
    }
}

/// Waits for the broker acknowledgement currently expected by `state`, sharing one single
/// absolute `deadline` across readiness waits, packet reads, and any interleaved `PUBACK` writes.
///
/// Returns `Some(secs)` if a `CONNACK` carrying `ServerKeepAlive(secs)` was processed.
async fn wait_for_broker_ack(
    socket: &mut TcpSocket<'_>,
    pkt_buf: &mut [u8],
    state: &mut ClientStateNoQueue,
    keepalive: &mut KeepAlive,
    sensors: &'static SharedSensors,
    deadline: Deadline,
) -> Result<Option<u16>, SessionError> {
    let mut server_keepalive = None;
    while state.waiting_for_responses() {
        wait_read_ready_until(socket, deadline).await?;
        match receive_and_dispatch(socket, pkt_buf, state, sensors, deadline).await? {
            DispatchEvent::Connected {
                server_keepalive: ka,
            } => {
                server_keepalive = ka;
            }
            DispatchEvent::PublishAndPubackSent => {
                keepalive.on_outbound(Instant::now().as_millis());
            }
            DispatchEvent::Suback
            | DispatchEvent::Pingresp
            | DispatchEvent::Publish
            | DispatchEvent::Other => {}
        }
    }
    Ok(server_keepalive)
}

/// Receives one complete MQTT 5.0 packet bounded by `deadline` and updates `state` and `sensors`.
async fn receive_and_dispatch(
    socket: &mut TcpSocket<'_>,
    pkt_buf: &mut [u8],
    state: &mut ClientStateNoQueue,
    sensors: &'static SharedSensors,
    deadline: Deadline,
) -> Result<DispatchEvent, SessionError> {
    enum PacketKind {
        Connack { server_keepalive: Option<u16> },
        Suback,
        Pingresp,
        Other,
    }

    enum Action {
        Done(DispatchEvent),
        SendPuback(PacketIdentifier, PublishReasonCode),
    }

    let action = {
        let read_timeout = remaining_duration(deadline)?;
        let mut client = PacketClient::new(ConnectionEmbedded::new(&mut *socket), pkt_buf);
        let packet: PacketGeneric<'_, MAX_MQTT_PROPERTIES, 0, 0> =
            match with_timeout(read_timeout, client.receive()).await {
                Ok(Ok(pkt)) => pkt,
                Ok(Err(err)) => return Err(SessionError::PacketRead(err)),
                Err(_) => return Err(SessionError::Timeout),
            };

        let kind = match &packet {
            PacketGeneric::Connack(connack) => {
                let mut server_keepalive = None;
                for prop in connack.properties().iter() {
                    if let ConnackProperty::ServerKeepAlive(ka) = prop {
                        server_keepalive = Some(ka.value());
                    }
                }
                PacketKind::Connack { server_keepalive }
            }
            PacketGeneric::Suback(_) => PacketKind::Suback,
            PacketGeneric::Pingresp(_) => PacketKind::Pingresp,
            _ => PacketKind::Other,
        };

        let event = state.receive(packet).map_err(SessionError::State)?;
        match event {
            ClientStateReceiveEvent::Ack => match kind {
                PacketKind::Connack { server_keepalive } => {
                    Action::Done(DispatchEvent::Connected { server_keepalive })
                }
                PacketKind::Suback => Action::Done(DispatchEvent::Suback),
                PacketKind::Pingresp => Action::Done(DispatchEvent::Pingresp),
                PacketKind::Other => Action::Done(DispatchEvent::Other),
            },
            ClientStateReceiveEvent::Publish { publish } => {
                handle_publish(publish.topic_name(), publish.payload(), sensors).await;
                Action::Done(DispatchEvent::Publish)
            }
            ClientStateReceiveEvent::PublishAndPuback { publish, puback } => {
                handle_publish(publish.topic_name(), publish.payload(), sensors).await;
                Action::SendPuback(*puback.packet_identifier(), *puback.reason_code())
            }
            ClientStateReceiveEvent::Disconnect { disconnect } => {
                return Err(SessionError::Disconnected(*disconnect.reason_code()));
            }
            ClientStateReceiveEvent::SubscriptionGrantedBelowMaximumQos { .. } => {
                Action::Done(DispatchEvent::Suback)
            }
            ClientStateReceiveEvent::PublishedMessageHadNoMatchingSubscribers
            | ClientStateReceiveEvent::NoSubscriptionExisted => Action::Done(DispatchEvent::Other),
        }
    };

    match action {
        Action::Done(event) => Ok(event),
        Action::SendPuback(id, code) => {
            let puback: Puback<'static, 0> = Puback::new(id, code, Default::default());
            send_packet(socket, pkt_buf, puback, deadline).await?;
            Ok(DispatchEvent::PublishAndPubackSent)
        }
    }
}

async fn handle_publish(topic: &str, payload: &[u8], sensors: &'static SharedSensors) {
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
    let outcome = {
        let mut guard = sensors.lock().await;
        match guard.ingest(&TOPICS, topic, payload, now_ms) {
            Ok(IngestOutcome::Updated(fields)) => {
                let value = fields.iter().next().and_then(|f| guard.latest_value(f));
                Ok(Some((fields, value)))
            }
            Ok(IngestOutcome::UnknownTopic) => Ok(None),
            Err(err) => Err(err),
        }
    };

    match outcome {
        Ok(Some((fields, Some(value)))) => {
            for field in fields {
                match (field, value) {
                    (SensorField::TempOutside, IngestedValue::Number(val)) => {
                        log::info!("MQTT: outside temperature: {:.1}°C", val);
                    }
                    (SensorField::TempInside, IngestedValue::Number(val)) => {
                        log::info!("MQTT: inside temperature: {:.1}°C", val);
                    }
                    (SensorField::Humidity, IngestedValue::Number(val)) => {
                        log::info!("MQTT: humidity: {:.0}%", val);
                    }
                    (SensorField::Illuminance, IngestedValue::Number(val)) => {
                        log::info!("MQTT: illuminance: {:.0} lx", val);
                    }
                    (SensorField::SystemDate, IngestedValue::Date(date)) => {
                        log::info!(
                            "MQTT: system date: {:04}-{:02}-{:02}",
                            date.year(),
                            date.month(),
                            date.day()
                        );
                    }
                    (SensorField::SystemTime, IngestedValue::Time(time)) => {
                        log::info!(
                            "MQTT: system time: {:02}:{:02}:{:02}",
                            time.hour(),
                            time.minute(),
                            time.second()
                        );
                    }
                    _ => {}
                }
            }
        }
        Ok(Some((_, None))) | Ok(None) => {}
        Err(err) => {
            log::warn!("MQTT: dropped message on '{}': {}", topic, err);
        }
    }
}
