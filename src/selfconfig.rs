//! Self-configuration: point the speaker's own ETAP URLs (marge / bmx / stats /
//! swUpdate) at this bridge and activate them by bouncing the cloud daemon,
//! so the install is "boot and done" with no manual ETAP step.
//!
//! Runs only when the bridge is on the speaker (loopback `speaker_api`). It is
//! idempotent (reads the current config first and does nothing if it already
//! matches) and carries safeguards learned the hard way:
//!   1. the bridge must answer `/healthz` locally BEFORE we repoint the speaker
//!      at it — so the cloud daemon never restarts into a dead endpoint;
//!   2. never bounce the cloud daemon while a marge account is set — a restart
//!      would sync an empty `/full` and WIPE the local presets;
//!   3. bounce STSCertified at most once, and verify it respawned; never loop;
//!   4. STSCertified clears the local presets when it restarts (verified on the
//!      device, even with no account), so re-sync the presets once the bounce
//!      has settled.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use crate::config::Config;
use crate::speaker::SyncWorker;

const ETAP_PORT: u16 = 17000;
const STS_DAEMON: &str = "STSCertified";
const ETAP_CONNECT: Duration = Duration::from_secs(3);
const ETAP_IO: Duration = Duration::from_secs(2);
// After bouncing STSCertified it clears the local LOCAL_INTERNET_RADIO presets
// (verified on the device, even with no account), so we wait for it to settle,
// then re-sync the presets. Long enough that the restart's own clear has run.
const RESYNC_AFTER_BOUNCE: Duration = Duration::from_secs(12);
// Cap on waiting for the boot reconcile to finish before the preset-wiping
// bounce. The speaker API is already confirmed up at that point, so the pass
// normally completes in a second or two; this only guards against a stall.
const WAIT_FIRST_PASS: Duration = Duration::from_secs(30);
// Wait up to ~3 min for the speaker's ETAP server at a cold boot.
const ETAP_WAIT_TRIES: u32 = 18;
const ETAP_WAIT_INTERVAL: Duration = Duration::from_secs(10);

// Persistent circuit breaker (files live in the config dir; survive reboot).
const MAX_ACTIVATIONS: u32 = 3;
const STATE_FILE: &str = "selfconfig.state";
const OFF_FILE: &str = "selfconfig.off";
const FAILED_FILE: &str = "selfconfig.FAILED";

/// The URLs this bridge wants the speaker to use, derived from its own port.
#[derive(Debug, PartialEq)]
pub struct Desired {
    pub base: String,
    pub marge: String,
    pub bmx: String,
    pub stats: String,
    pub swupdate: String,
}

pub fn desired(port: u16) -> Desired {
    let base = format!("http://127.0.0.1:{port}");
    Desired {
        marge: format!("{base}/marge"),
        bmx: format!("{base}/bmx/registry/v1/services"),
        stats: base.clone(),
        swupdate: format!("{base}/updates/soundtouch"),
        base,
    }
}

/// The ETAP commands that set every URL to the desired values.
pub fn set_commands(d: &Desired) -> Vec<String> {
    vec![
        format!("sys configuration margeServerUrl \"{}\"", d.marge),
        format!("sys configuration bmxRegistryUrl \"{}\"", d.bmx),
        format!("sys configuration statsServerUrl \"{}\"", d.stats),
        format!("sys configuration swUpdateUrl \"{}\"", d.swupdate),
        format!("envswitch boseurls set \"{}\" \"{}\"", d.base, d.swupdate),
    ]
}

/// Reads one value out of a `getpdo CurrentSystemConfiguration` dump, e.g.
/// `margeServerUrl { text: "http://..." }` (the key line may carry a `->`
/// prompt prefix).
pub fn parse_pdo_value(text: &str, key: &str) -> Option<String> {
    let mut lines = text.lines();
    let header = format!("{key} {{");
    while let Some(l) = lines.next() {
        if l.trim_start().trim_start_matches("->").starts_with(&header) {
            for l2 in lines.by_ref() {
                let t = l2.trim();
                if let Some(rest) = t.strip_prefix("text:") {
                    return Some(rest.trim().trim_matches('"').to_string());
                }
                if t == "}" {
                    break;
                }
            }
            return None;
        }
    }
    None
}

/// True if any of the four readable URLs differs from desired (boseurls is not
/// readable over ETAP, so it is only ever written, not compared).
pub fn needs_change(current: &str, d: &Desired) -> bool {
    let get = |k| parse_pdo_value(current, k);
    get("margeServerUrl").as_deref() != Some(d.marge.as_str())
        || get("bmxRegistryUrl").as_deref() != Some(d.bmx.as_str())
        || get("statsServerUrl").as_deref() != Some(d.stats.as_str())
        || get("swUpdateUrl").as_deref() != Some(d.swupdate.as_str())
}

fn host_of(addr: &str) -> &str {
    addr.rsplit_once(':').map(|(h, _)| h).unwrap_or(addr)
}

fn port_of(addr: &str) -> Option<u16> {
    addr.rsplit_once(':').and_then(|(_, p)| p.parse().ok())
}

fn is_loopback(host: &str) -> bool {
    host == "localhost" || host == "::1" || host.starts_with("127.")
}

/// Sends one ETAP command and returns whatever the CLI wrote back (reads until
/// the socket goes idle for `ETAP_IO`).
fn etap(addr: &str, cmd: &str) -> Result<String, String> {
    let sock = addr
        .to_socket_addrs()
        .map_err(|e| format!("resolve {addr}: {e}"))?
        .next()
        .ok_or_else(|| format!("resolve {addr}: no address"))?;
    let mut s =
        TcpStream::connect_timeout(&sock, ETAP_CONNECT).map_err(|e| format!("connect: {e}"))?;
    let _ = s.set_read_timeout(Some(ETAP_IO));
    let _ = s.set_write_timeout(Some(ETAP_IO));
    s.write_all(format!("{cmd}\r\n").as_bytes())
        .map_err(|e| format!("write: {e}"))?;
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    while let Ok(n) = s.read(&mut tmp) {
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.len() > 64 * 1024 || buf.windows(4).any(|w| w == b"->OK") {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// True once the bridge answers `ok` on `/healthz` at 127.0.0.1:port. Retries
/// briefly so a just-started server is given time to accept.
fn healthz_ok(port: u16) -> bool {
    let addr = format!("127.0.0.1:{port}");
    for _ in 0..10 {
        if let Ok(mut s) = TcpStream::connect(&addr) {
            let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
            if s.write_all(b"GET /healthz HTTP/1.0\r\n\r\n").is_ok() {
                let mut out = String::new();
                let _ = s.read_to_string(&mut out);
                if out.contains("\r\n\r\nok") || out.ends_with("ok") {
                    return true;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    false
}

/// `Some(true)` if `margeAccountUUID` is confirmed empty, `Some(false)` if an
/// account is set, `None` if `/info` could not be read (treated as "unknown":
/// do not bounce).
fn account_is_empty(cfg: &Config) -> Option<bool> {
    let (status, body) = crate::speaker::http_call(&cfg.speaker_api, "GET", "/info", None).ok()?;
    if status != 200 {
        return None;
    }
    let uuid = body
        .split_once("<margeAccountUUID>")
        .and_then(|(_, rest)| rest.split_once("</margeAccountUUID>"))
        .map(|(v, _)| v.trim().to_string());
    match uuid {
        Some(v) => Some(v.is_empty()),
        // Self-closing <margeAccountUUID/> also means empty.
        None if body.contains("<margeAccountUUID") => Some(true),
        None => None,
    }
}

fn sts_present() -> bool {
    Command::new("pidof")
        .arg(STS_DAEMON)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Kills STSCertified once; shepherdd respawns it. Returns whether it came back.
///
/// NOTE (unverified): static firmware analysis suggests `margeServerUrl` is
/// actually read by BoseApp, not STSCertified, and that BoseApp must be bounced
/// via a shepherd config toggle (never `kill`ed — it has `recovery="reboot"`).
/// This STSCertified bounce is kept as the SAFE option until that is confirmed
/// on-device.
fn bounce_sts() -> Result<bool, String> {
    Command::new("sh")
        .arg("-c")
        .arg(format!("kill $(pidof {STS_DAEMON})"))
        .status()
        .map_err(|e| format!("kill: {e}"))?;
    for _ in 0..10 {
        std::thread::sleep(Duration::from_secs(1));
        if sts_present() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A snapshot of the self-config circuit-breaker state, for the status page.
pub struct SelfConfigStatus {
    pub disabled: bool,
    pub attempts: u32,
    pub max: u32,
    pub gave_up: bool,
    pub failed_note: Option<String>,
}

/// Reads the breaker files so the status page can show whether self-config is
/// healthy, disabled, or has given up.
pub fn status(dir: &Path) -> SelfConfigStatus {
    let attempts = activation_count(dir);
    let failed_note = std::fs::read_to_string(dir.join(FAILED_FILE))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    SelfConfigStatus {
        disabled: dir.join(OFF_FILE).exists(),
        attempts,
        max: MAX_ACTIVATIONS,
        gave_up: failed_note.is_some() || attempts >= MAX_ACTIVATIONS,
        failed_note,
    }
}

fn parse_count(s: &str) -> u32 {
    s.trim().parse().unwrap_or(0)
}

fn activation_count(dir: &Path) -> u32 {
    std::fs::read_to_string(dir.join(STATE_FILE))
        .map(|s| parse_count(&s))
        .unwrap_or(0)
}

/// Increments and persists the activation counter, flushing to flash before a
/// potentially reboot-causing bounce so the attempt is not lost on reboot.
fn record_activation(dir: &Path) -> u32 {
    let n = activation_count(dir) + 1;
    let _ = std::fs::write(dir.join(STATE_FILE), n.to_string());
    let _ = Command::new("sync").status();
    n
}

fn reset_breaker(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(STATE_FILE));
    let _ = std::fs::remove_file(dir.join(FAILED_FILE));
}

fn write_failed(dir: &Path, msg: &str) {
    let _ = std::fs::write(dir.join(FAILED_FILE), msg);
}

/// Runs the whole self-configuration pass. Safe to call on every start.
/// `state_dir` holds the persistent circuit-breaker files.
pub fn run(cfg: &Config, state_dir: &Path, resync: &SyncWorker) {
    let host = host_of(&cfg.speaker_api);
    if !is_loopback(host) {
        info!("self-config: speaker_api {host} is not loopback; skipping (not on the speaker)");
        return;
    }
    // Runtime kill switch: a human can stop self-config by creating this file.
    if state_dir.join(OFF_FILE).exists() {
        info!("self-config: disabled ({OFF_FILE} present); skipping");
        return;
    }
    let port = port_of(&cfg.listen).unwrap_or(8181);
    let etap_addr = format!("{host}:{ETAP_PORT}");

    // On a cold boot the bridge (boot hook) can come up before the speaker's
    // ETAP server, so wait for it rather than skipping self-config (and the
    // Mode B pairing) for this whole boot.
    let current = match wait_for_etap(&etap_addr) {
        Some(t) => t,
        None => {
            info!("self-config: ETAP not reachable on {etap_addr} after waiting; skipping");
            return;
        }
    };

    let d = desired(port);
    if !needs_change(&current, &d) {
        // Reaching a matching config is the success signal: clear the breaker.
        reset_breaker(state_dir);
        info!("self-config: speaker already points at the bridge; nothing to do");
        ensure_mode_b_paired(cfg);
        return;
    }

    // Circuit breaker: after MAX_ACTIVATIONS activation attempts that never
    // reached a matching config, STOP. This caps any reboot/bounce loop (a URL
    // normalization mismatch, or a bounce that reboots the device) at a few
    // attempts instead of forever.
    let count = activation_count(state_dir);
    if count >= MAX_ACTIVATIONS {
        let msg = format!(
            "self-config gave up after {count} activation attempts without reaching a stable configured state (possible URL-normalization mismatch, or a bounce that reboots). Fix the cause, then clear {STATE_FILE} (and {FAILED_FILE}) to re-enable, or create {OFF_FILE} to keep it off.\n"
        );
        write_failed(state_dir, &msg);
        warn!(
            "self-config: circuit breaker tripped after {count} attempts; refusing to act. See {}/{FAILED_FILE} (create {OFF_FILE} to disable, clear {STATE_FILE} to re-enable).",
            state_dir.display()
        );
        return;
    }

    // Safeguard 1: never repoint the speaker at a bridge that is not answering.
    if !healthz_ok(port) {
        warn!("self-config: bridge /healthz not answering on 127.0.0.1:{port}; leaving speaker config unchanged");
        return;
    }

    info!(
        "self-config: pointing the speaker's ETAP URLs at the bridge (port {port}); attempt {}/{MAX_ACTIVATIONS}",
        count + 1
    );
    for cmd in set_commands(&d) {
        if let Err(e) = etap(&etap_addr, &cmd) {
            warn!(
                "self-config: ETAP command failed ({e}); stopping, speaker left partly configured"
            );
            return;
        }
    }

    // Safeguard 2: bouncing with an account set would sync an empty /full and
    // wipe the local presets. Only activate in the clean accountless state.
    match account_is_empty(cfg) {
        Some(true) => {
            // Let the boot reconcile finish first: the bounce wipes the presets,
            // and reconcile must read (and import) them BEFORE that. We just read
            // /info above, so the speaker API is up and the pass completes in a
            // second or two; the wait is bounded so it can never deadlock here.
            if !resync.wait_for_first_pass(WAIT_FIRST_PASS) {
                warn!(
                    "self-config: boot preset reconcile did not finish within {WAIT_FIRST_PASS:?}; bouncing anyway"
                );
            }
            // Persist the attempt BEFORE the (potentially reboot-causing) bounce
            // so it still counts toward the breaker if the device reboots.
            let n = record_activation(state_dir);
            info!("self-config: bouncing {STS_DAEMON} to apply (attempt {n}/{MAX_ACTIVATIONS})");
            match bounce_sts() {
                Ok(true) => {
                    info!("self-config: bounced {STS_DAEMON}; speaker should now use the bridge")
                }
                Ok(false) => {
                    warn!("self-config: URLs set but {STS_DAEMON} did not come back; reboot to apply")
                }
                Err(e) => {
                    warn!("self-config: URLs set but could not bounce {STS_DAEMON} ({e}); reboot to apply")
                }
            }
            // The bounce wiped the presets written at startup (STSCertified
            // clears them on restart). Wait for it to settle, then re-sync.
            info!(
                "self-config: re-syncing presets after the {STS_DAEMON} bounce (it clears them on restart)"
            );
            std::thread::sleep(RESYNC_AFTER_BOUNCE);
            resync.trigger();
        }
        Some(false) => warn!(
            "self-config: URLs set but a marge account is still set; NOT bouncing (would wipe presets). Remove the account, then reboot."
        ),
        None => warn!(
            "self-config: URLs set but could not read /info to check the account; NOT bouncing to be safe. Reboot to apply."
        ),
    }
    ensure_mode_b_paired(cfg);
}

/// Polls ETAP until it answers with a config dump, for a cold boot where the
/// speaker's services start after the bridge. Returns the dump, or None if it
/// never answers within the window.
fn wait_for_etap(addr: &str) -> Option<String> {
    for attempt in 1..=ETAP_WAIT_TRIES {
        if let Ok(t) = etap(addr, "getpdo CurrentSystemConfiguration") {
            if t.contains("margeServerUrl") {
                return Some(t);
            }
        }
        if attempt < ETAP_WAIT_TRIES {
            std::thread::sleep(ETAP_WAIT_INTERVAL);
        }
    }
    None
}

/// Mode B pairing: make the speaker use its OWN device id as the marge account,
/// so `/account/{deviceid}/full` serves it the presets and the physical preset
/// buttons work (they recall from the account preset list, which the speaker
/// syncs from /full). Idempotent, and re-pairs even when already paired: that
/// forces the speaker to re-sync its account presets, which it can miss at boot
/// if the bridge was not up yet (e.g. after a hard power-cycle) — leaving the
/// buttons with nothing to recall. A real marge account (not this device's id)
/// is left untouched.
fn ensure_mode_b_paired(cfg: &Config) {
    let Some((device_id, account)) = speaker_identity(cfg) else {
        warn!("self-config: cannot read /info; skipping Mode B pairing");
        return;
    };
    if let Some(a) = &account {
        if !a.is_empty() && a != &device_id {
            warn!("self-config: marge account {a} is set (not this device); leaving it, not pairing Mode B");
            return;
        }
    }
    let body = format!(
        "<PairDeviceWithAccount><accountId>{device_id}</accountId><userAuthToken>bridge</userAuthToken></PairDeviceWithAccount>"
    );
    match crate::speaker::http_call(&cfg.speaker_api, "POST", "/setMargeAccount", Some(&body)) {
        Ok((200, resp))
            if resp.contains(&format!("<margeAccountUUID>{device_id}</margeAccountUUID>")) =>
        {
            info!("self-config: Mode B paired as {device_id}; preset buttons use the bridge's presets")
        }
        Ok((status, _)) => warn!("self-config: Mode B pairing returned HTTP {status}"),
        Err(e) => warn!("self-config: Mode B pairing failed: {e}"),
    }
}

/// Reads the speaker's `/info`: `(deviceID attribute, margeAccountUUID text)`.
/// The account is `None` for a self-closing `<margeAccountUUID/>` (also empty).
fn speaker_identity(cfg: &Config) -> Option<(String, Option<String>)> {
    let (status, body) = crate::speaker::http_call(&cfg.speaker_api, "GET", "/info", None).ok()?;
    if status != 200 {
        return None;
    }
    let device_id = body
        .split_once("deviceID=\"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(v, _)| v.trim().to_string())
        .filter(|v| !v.is_empty())?;
    let account = body
        .split_once("<margeAccountUUID>")
        .and_then(|(_, rest)| rest.split_once("</margeAccountUUID>"))
        .map(|(v, _)| v.trim().to_string());
    Some((device_id, account))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
->margeServerUrl {
  text: \"https://old.example/marge\"
}
statsServerUrl {
  text: \"https://old.example\"
}
swUpdateUrl {
  text: \"https://old.example\"
}
bmxRegistryUrl {
  text: \"https://old.example/bmx/registry/v1/services\"
}
->OK
->";

    #[test]
    fn desired_urls_from_port() {
        let d = desired(8181);
        assert_eq!(d.base, "http://127.0.0.1:8181");
        assert_eq!(d.marge, "http://127.0.0.1:8181/marge");
        assert_eq!(d.bmx, "http://127.0.0.1:8181/bmx/registry/v1/services");
        assert_eq!(d.stats, "http://127.0.0.1:8181");
        assert_eq!(d.swupdate, "http://127.0.0.1:8181/updates/soundtouch");
    }

    #[test]
    fn parses_pdo_values() {
        assert_eq!(
            parse_pdo_value(SAMPLE, "margeServerUrl").as_deref(),
            Some("https://old.example/marge")
        );
        assert_eq!(
            parse_pdo_value(SAMPLE, "bmxRegistryUrl").as_deref(),
            Some("https://old.example/bmx/registry/v1/services")
        );
        assert_eq!(parse_pdo_value(SAMPLE, "nope"), None);
    }

    #[test]
    fn needs_change_detects_mismatch_and_match() {
        let d = desired(8181);
        assert!(needs_change(SAMPLE, &d), "old URLs should need a change");

        let matching = format!(
            "margeServerUrl {{\n  text: \"{}\"\n}}\nbmxRegistryUrl {{\n  text: \"{}\"\n}}\nstatsServerUrl {{\n  text: \"{}\"\n}}\nswUpdateUrl {{\n  text: \"{}\"\n}}\n->OK",
            d.marge, d.bmx, d.stats, d.swupdate
        );
        assert!(
            !needs_change(&matching, &d),
            "already-correct URLs should not need a change"
        );
    }

    #[test]
    fn set_commands_cover_all_urls() {
        let cmds = set_commands(&desired(8181));
        assert_eq!(cmds.len(), 5);
        assert!(cmds[0].contains("margeServerUrl \"http://127.0.0.1:8181/marge\""));
        assert!(cmds[4].starts_with("envswitch boseurls set "));
        assert!(cmds[4].contains("\"http://127.0.0.1:8181\""));
    }

    #[test]
    fn parse_count_tolerant() {
        assert_eq!(parse_count("3\n"), 3);
        assert_eq!(parse_count(""), 0);
        assert_eq!(parse_count("garbage"), 0);
    }

    #[test]
    fn breaker_counts_resets_and_trips() {
        let dir = std::env::temp_dir().join(format!("sc-breaker-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        reset_breaker(&dir);
        assert_eq!(activation_count(&dir), 0);
        assert_eq!(record_activation(&dir), 1);
        assert_eq!(record_activation(&dir), 2);
        assert_eq!(record_activation(&dir), 3);
        assert!(
            activation_count(&dir) >= MAX_ACTIVATIONS,
            "should be tripped"
        );
        reset_breaker(&dir);
        assert_eq!(activation_count(&dir), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn address_helpers() {
        assert_eq!(host_of("127.0.0.1:8090"), "127.0.0.1");
        assert_eq!(port_of("0.0.0.0:8181"), Some(8181));
        assert!(is_loopback("127.0.0.1"));
        assert!(is_loopback("localhost"));
        assert!(!is_loopback("192.168.1.50"));
    }
}
