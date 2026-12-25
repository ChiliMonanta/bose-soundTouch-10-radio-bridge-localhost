//! Minimal leveled logging to stderr.

use std::sync::atomic::{AtomicBool, Ordering};

static DEBUG: AtomicBool = AtomicBool::new(false);

pub fn set_debug(on: bool) {
    DEBUG.store(on, Ordering::Relaxed);
}

pub fn debug_enabled() -> bool {
    DEBUG.load(Ordering::Relaxed)
}

macro_rules! log_at {
    ($lvl:literal, $($t:tt)*) => {
        eprintln!("{} {} {}", $crate::timefmt::rfc3339($crate::timefmt::now_secs()), $lvl, format_args!($($t)*))
    };
}

macro_rules! debug {
    ($($t:tt)*) => { if $crate::log::debug_enabled() { log_at!("DEBUG", $($t)*) } };
}
macro_rules! info {
    ($($t:tt)*) => { log_at!("INFO", $($t)*) };
}
macro_rules! warn {
    ($($t:tt)*) => { log_at!("WARN", $($t)*) };
}
macro_rules! error {
    ($($t:tt)*) => { log_at!("ERROR", $($t)*) };
}
