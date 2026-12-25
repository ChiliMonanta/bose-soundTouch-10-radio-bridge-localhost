//! bose-bridge: emulates the (shut down) Bose cloud endpoints a SoundTouch
//! speaker needs to play LOCAL_INTERNET_RADIO presets. Designed to run on the
//! speaker itself, configured from a small YAML file.

#[macro_use]
mod log;
mod b64;
mod config;
mod http;
mod json;
mod routes;
mod selfconfig;
mod server;
mod speaker;
mod status;
mod timefmt;

use std::path::PathBuf;
use std::process::ExitCode;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Searched in order when `--config` is not given.
const DEFAULT_CONFIG_PATHS: &[&str] = &[
    "/mnt/nv/bose-bridge/bose-bridge.yaml",
    "/etc/bose-bridge.yaml",
    "bose-bridge.yaml",
];

fn usage() {
    eprintln!(
        "bose-bridge {VERSION}\n\
         \n\
         Usage: bose-bridge [-c|--config <file>] [--check]\n\
         \n\
         \x20 -c, --config <file>  YAML config (default: first existing of\n\
         \x20                      {})\n\
         \x20     --check          validate config, print presets and exit\n\
         \x20 -V, --version        print version\n\
         \x20 -h, --help           this help",
        DEFAULT_CONFIG_PATHS.join(", ")
    );
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let mut config_path: Option<PathBuf> = None;
    let mut check = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-c" | "--config" => match args.next() {
                Some(p) => config_path = Some(PathBuf::from(p)),
                None => {
                    usage();
                    return ExitCode::from(2);
                }
            },
            "--check" => check = true,
            "-V" | "--version" => {
                println!("bose-bridge {VERSION}");
                return ExitCode::SUCCESS;
            }
            "-h" | "--help" => {
                usage();
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("unknown argument: {other}");
                usage();
                return ExitCode::from(2);
            }
        }
    }

    let path = config_path.or_else(|| {
        DEFAULT_CONFIG_PATHS
            .iter()
            .map(PathBuf::from)
            .find(|p| p.is_file())
    });

    let cfg = match &path {
        Some(p) => match config::load(p) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("config error in {}: {e}", p.display());
                return ExitCode::from(1);
            }
        },
        None => config::Config::default(),
    };

    if check {
        match &path {
            Some(p) => println!("config: {}", p.display()),
            None => println!("config: <none found, defaults>"),
        }
        println!("listen: {}", cfg.listen);
        println!("speaker_api: {}", cfg.speaker_api);
        println!("sync_presets: {}", cfg.sync_presets);
        for p in &cfg.presets {
            println!("preset {}: {} -> {}", p.slot, p.name, p.url);
        }
        return ExitCode::SUCCESS;
    }

    log::set_debug(cfg.debug);
    match &path {
        Some(p) => info!("using config {}", p.display()),
        None => warn!("no config file found; running with defaults (legacy presets only)"),
    }

    match server::run(cfg, path) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            error!("{e}");
            ExitCode::from(1)
        }
    }
}
