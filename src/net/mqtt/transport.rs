//! DNS resolution, TCP connection setup, and absolute-deadline MQTT packet transport.

use core::error::Error;
use core::fmt;
use core::future::{Future as _, poll_fn};
use core::net::Ipv4Addr;
use core::pin::pin;
use core::task::Poll;

use embassy_net::dns::{self, DnsQueryType, DnsSocket};
use embassy_net::tcp::{ConnectError, TcpSocket};
use embassy_net::{IpAddress, Stack};
use embassy_time::{Duration, Instant, with_timeout};
use mountain_mqtt::client_state::ClientStateError;
use mountain_mqtt::codec::write::Write as MqttPacketWrite;
use mountain_mqtt::data::reason_code::DisconnectReasonCode;
use mountain_mqtt::embedded_io_async::ConnectionEmbedded;
use mountain_mqtt::error::{PacketReadError, PacketWriteError};
use mountain_mqtt::packet_client::PacketClient;
use mountain_mqtt::packets::packet::Packet;
use weather_core::mqtt_session::Deadline;

use super::MQTT_IO_TIMEOUT;

/// Typed error returned when resolving the configured MQTT broker hostname fails.
#[derive(Debug)]
pub(super) enum ResolveError {
    /// DNS query succeeded but returned zero IPv4 A records.
    NoRecords,
    /// Underlying `embassy-net` DNS resolver reported an error.
    DnsFailed(dns::Error),
    /// DNS query exceeded [`MQTT_IO_TIMEOUT`].
    Timeout,
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoRecords => f.write_str("DNS returned no A records"),
            Self::DnsFailed(err) => write!(f, "DNS lookup failed ({err:?})"),
            Self::Timeout => f.write_str("DNS lookup timed out"),
        }
    }
}

impl Error for ResolveError {}

/// Typed error returned when establishing the TCP connection to the MQTT broker fails.
#[derive(Debug)]
pub(super) enum TcpConnectError {
    /// Underlying TCP connect handshake failed.
    Failed(ConnectError),
    /// TCP connect handshake exceeded [`MQTT_IO_TIMEOUT`].
    Timeout,
}

impl fmt::Display for TcpConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Failed(err) => write!(f, "socket error ({err:?})"),
            Self::Timeout => f.write_str("timed out"),
        }
    }
}

impl Error for TcpConnectError {}

/// Terminal error for an active MQTT session, triggering socket teardown and reconnect.
#[derive(Debug)]
pub(super) enum SessionError {
    /// A bounded I/O deadline or keepalive `PINGRESP` timeout expired.
    Timeout,
    /// Underlying WiFi station link went down.
    LinkDown,
    /// Broker closed the TCP connection cleanly or half-closed its write side.
    PeerClosed,
    /// Encoding or writing an outbound MQTT packet failed.
    PacketWrite(PacketWriteError),
    /// Reading or decoding an inbound MQTT packet failed.
    PacketRead(PacketReadError),
    /// MQTT 5.0 protocol or authentication state machine rejected an event.
    State(ClientStateError),
    /// Broker sent an explicit MQTT 5.0 `DISCONNECT` packet.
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

impl Error for SessionError {}

/// Resolves an IPv4 literal or DNS hostname to an [`IpAddress`].
pub(super) async fn resolve_broker_host(
    stack: Stack<'static>,
    host: &str,
) -> Result<IpAddress, ResolveError> {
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
                Err(ResolveError::NoRecords)
            }
        }
        Ok(Err(err)) => Err(ResolveError::DnsFailed(err)),
        Err(_) => Err(ResolveError::Timeout),
    }
}

/// Establishes a TCP connection to `(broker_ip, port)` bounded by [`MQTT_IO_TIMEOUT`].
pub(super) async fn connect_tcp(
    socket: &mut TcpSocket<'_>,
    broker_ip: IpAddress,
    port: u16,
) -> Result<(), TcpConnectError> {
    match with_timeout(MQTT_IO_TIMEOUT, socket.connect((broker_ip, port))).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(err)) => Err(TcpConnectError::Failed(err)),
        Err(_) => Err(TcpConnectError::Timeout),
    }
}

/// Computes the remaining [`Duration`] until `deadline`, returning [`SessionError::Timeout`]
/// immediately once expired.
pub(super) fn remaining_duration(deadline: Deadline) -> Result<Duration, SessionError> {
    let rem_ms = deadline
        .remaining_ms(Instant::now().as_millis())
        .ok_or(SessionError::Timeout)?;
    Ok(Duration::from_millis(rem_ms))
}

/// Waits until `socket` has unread inbound bytes (`Ok(())`), or returns
/// [`SessionError::PeerClosed`] immediately once the peer closes or resets the connection.
///
/// Cancel-safe (consumes zero bytes). Unlike raw `TcpSocket::wait_read_ready()`, this also
/// resolves on peer `FIN`/`RST` when the receive buffer is empty (`!can_recv() && !may_recv()`).
pub(super) async fn wait_read_or_eof(socket: &TcpSocket<'_>) -> Result<(), SessionError> {
    poll_fn(|cx| {
        if socket.can_recv() {
            return Poll::Ready(Ok(()));
        }
        if !socket.may_recv() {
            return Poll::Ready(Err(SessionError::PeerClosed));
        }
        let mut fut = pin!(socket.wait_read_ready());
        match fut.as_mut().poll(cx) {
            Poll::Ready(()) => {
                if socket.can_recv() {
                    Poll::Ready(Ok(()))
                } else if !socket.may_recv() {
                    Poll::Ready(Err(SessionError::PeerClosed))
                } else {
                    Poll::Pending
                }
            }
            Poll::Pending => Poll::Pending,
        }
    })
    .await
}

/// Waits until `socket` has inbound bytes (or EOF) before `deadline` expires.
pub(super) async fn wait_read_ready_until(
    socket: &TcpSocket<'_>,
    deadline: Deadline,
) -> Result<(), SessionError> {
    let timeout = remaining_duration(deadline)?;
    match with_timeout(timeout, wait_read_or_eof(socket)).await {
        Ok(result) => result,
        Err(_) => Err(SessionError::Timeout),
    }
}

/// Encodes and transmits a single MQTT packet bounded by `deadline`.
pub(super) async fn send_packet<P>(
    socket: &mut TcpSocket<'_>,
    pkt_buf: &mut [u8],
    packet: P,
    deadline: Deadline,
) -> Result<(), SessionError>
where
    P: Packet + MqttPacketWrite,
{
    let timeout = remaining_duration(deadline)?;
    let mut client = PacketClient::new(ConnectionEmbedded::new(socket), pkt_buf);
    match with_timeout(timeout, client.send(packet)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(err)) => Err(SessionError::PacketWrite(err)),
        Err(_) => Err(SessionError::Timeout),
    }
}
