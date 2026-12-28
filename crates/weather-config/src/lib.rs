//! Compile-time device configuration parsing, validation, and Rust code generation.
//!
//! Reuses URI validation, client-ID/topic length limits, timezone bounds, and night-mode
//! validation directly from `weather-core` so build-time and runtime rules never drift.

mod codegen;
mod error;
mod model;
mod validate;

use std::fs;
use std::io;
use std::path::Path;

pub use error::ConfigError;
pub use model::{AppConfig, DisplayConfig, MqttConfig, TopicsConfig, WifiConfig};
pub use validate::{
    MAX_WIFI_PASSWORD_LEN, MAX_WIFI_SSID_LEN, MIN_WIFI_PASSWORD_LEN, parse_and_validate,
};

/// Default per-device TOML configuration file path (gitignored).
pub const DEFAULT_CONFIG_PATH: &str = "config/app_config.toml";

/// Tracked example configuration file path referenced in missing-file diagnostics.
pub const EXAMPLE_CONFIG_PATH: &str = "config/app_config.toml.example";

/// Environment variable overriding [`DEFAULT_CONFIG_PATH`] during builds.
pub const CONFIG_PATH_ENV: &str = "APP_CONFIG_PATH";

/// Reads, parses, and validates a TOML device configuration file from disk.
///
/// # Errors
///
/// Returns [`ConfigError::MissingFile`] when `config_path` does not exist,
/// [`ConfigError::ReadFile`] on other I/O failures, or a parsing/validation error.
pub fn load_config_file(config_path: &Path) -> Result<AppConfig, ConfigError> {
    let raw_toml = fs::read_to_string(config_path).map_err(|source| {
        if source.kind() == io::ErrorKind::NotFound {
            ConfigError::MissingFile {
                path: config_path.to_path_buf(),
            }
        } else {
            ConfigError::ReadFile {
                path: config_path.to_path_buf(),
                source,
            }
        }
    })?;

    validate::parse_and_validate_with_path(Some(config_path.to_path_buf()), &raw_toml)
}

/// Reads, validates, and compiles `config_path` into a Rust source file at `out_path`.
///
/// # Errors
///
/// Returns [`ConfigError`] on missing/unreadable input, invalid TOML, validation
/// failure, or failure writing `out_path`.
pub fn compile_config_file(config_path: &Path, out_path: &Path) -> Result<(), ConfigError> {
    let cfg = load_config_file(config_path)?;
    let generated = cfg.generate_rust_source();
    fs::write(out_path, generated).map_err(|source| ConfigError::WriteFile {
        path: out_path.to_path_buf(),
        source,
    })
}
