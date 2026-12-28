//! MQTT broker URI parsing, client ID formatting, credential normalization, and
//! MQTT 5.0 keepalive / deadline session timing.

pub mod session;
mod uri;

pub use uri::{
    BrokerUri, ClientIdError, DEFAULT_MQTT_KEEPALIVE_SECS, DEFAULT_MQTT_PORT, MAX_CLIENT_ID_LEN,
    MAX_CLIENT_ID_PREFIX_LEN, MAX_DNS_LABEL_LEN, MAX_HOSTNAME_LEN, MQTT_PACKET_BUF_SIZE, UriError,
    connect_packet_len, format_client_id, normalize_credential, parse_broker_uri,
};
