use std::env;
use std::path::{Path, PathBuf};
use std::process;

use weather_config::{CONFIG_PATH_ENV, DEFAULT_CONFIG_PATH, compile_config_file};

fn main() {
    println!("cargo:rerun-if-env-changed={CONFIG_PATH_ENV}");

    let config_path = env::var(CONFIG_PATH_ENV)
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(DEFAULT_CONFIG_PATH));

    println!("cargo:rerun-if-changed={}", config_path.display());

    let out_dir = env::var("OUT_DIR").unwrap_or_else(|err| {
        eprintln!("error: OUT_DIR is not set: {err}");
        process::exit(1);
    });
    let out_path = Path::new(&out_dir).join("app_config.rs");

    if let Err(err) = compile_config_file(&config_path, &out_path) {
        eprintln!("error: {err}");
        process::exit(1);
    }
}
