//! Talks to the speaker's own local web API (port 8090) to keep its preset
//! buttons in sync with the config file.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::config::{self, Config, Preset};
use crate::routes::xml_escape;
use crate::server::State;
use crate::{b64, json, timefmt};

const MAX_ATTEMPTS: u32 = 30;
const RETRY_DELAY: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const IO_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RESPONSE: usize = 1024 * 1024;

#[derive(Clone)]
pub struct SyncWorker {
    tx: Sender<()>,
    // Set true once the first sync pass (the boot reconcile) has completed.
    // self-config waits on this before its preset-wiping bounce, so the
    // reconcile provably reads the speaker's presets before they are cleared —
    // a real happens-before, not a timing assumption.
    first_pass: Arc<(Mutex<bool>, Condvar)>,
}

impl SyncWorker {
    /// Starts the background worker. Each `trigger()` (re)runs a sync with the
    /// current config, retrying while the speaker's API is not up yet.
    pub fn start(state: Arc<State>) -> SyncWorker {
        let (tx, rx) = mpsc::channel::<()>();
        let first_pass = Arc::new((Mutex::new(false), Condvar::new()));
        let fp = first_pass.clone();
        let spawned = thread::Builder::new()
            .name("preset-sync".into())
            .stack_size(128 * 1024)
            // `first_run` makes the FIRST successful pass a reconcile (the speaker
            // decides direction: keep what is already on the buttons, or receive
            // our presets if it is empty). Every later trigger — a config reload,
            // a `/stations` save, the post-bounce re-sync — is a plain push, so an
            // explicit edit always reaches the speaker and never gets re-imported.
            .spawn(move || {
                let mut first_run = true;
                loop {
                    if rx.recv().is_err() {
                        return;
                    }
                    'run: loop {
                        while rx.try_recv().is_ok() {}
                        let cfg = state.config();
                        if !cfg.sync_presets {
                            break;
                        }
                        for attempt in 1..=MAX_ATTEMPTS {
                            let now = timefmt::rfc3339(timefmt::now_secs());
                            let result = if first_run {
                                reconcile(&cfg, state.config_path.as_deref())
                            } else {
                                sync_presets(&cfg).map(Outcome::Pushed)
                            };
                            match result {
                                Ok(outcome) => {
                                    first_run = false;
                                    let note = apply_outcome(&state, &cfg, outcome);
                                    state.stats.set_last_sync(format!("{now} · {note}"));
                                    // The boot reconcile is done (presets read,
                                    // any import persisted): release self-config
                                    // to bounce.
                                    let (m, cv) = &*fp;
                                    *m.lock().unwrap_or_else(|e| e.into_inner()) = true;
                                    cv.notify_all();
                                    break 'run;
                                }
                                Err(e) => {
                                    warn!("preset sync attempt {attempt}/{MAX_ATTEMPTS}: {e}");
                                    state
                                        .stats
                                        .set_last_sync(format!("{now} · attempt {attempt}: {e}"));
                                }
                            }
                            match rx.recv_timeout(RETRY_DELAY) {
                                Ok(()) => continue 'run,
                                Err(RecvTimeoutError::Timeout) => {}
                                Err(RecvTimeoutError::Disconnected) => return,
                            }
                        }
                        warn!("giving up preset sync until next config change");
                        break;
                    }
                }
            });
        if let Err(e) = spawned {
            warn!("cannot start preset sync thread: {e}");
        }
        SyncWorker { tx, first_pass }
    }

    pub fn trigger(&self) {
        let _ = self.tx.send(());
    }

    /// Blocks until the first sync pass (the boot reconcile) has completed, or
    /// `timeout` elapses. Returns whether it completed. self-config calls this
    /// before its bounce so the reconcile reads the speaker's presets before
    /// they are wiped. Bounded, so a never-finishing pass can't deadlock it.
    pub fn wait_for_first_pass(&self, timeout: Duration) -> bool {
        let (m, cv) = &*self.first_pass;
        let mut done = m.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = Instant::now() + timeout;
        while !*done {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (g, res) = cv
                .wait_timeout(done, remaining)
                .unwrap_or_else(|e| e.into_inner());
            done = g;
            if res.timed_out() {
                return *done;
            }
        }
        true
    }
}

/// The `location` stored in a speaker preset: base64url JSON carrying the
/// slot (resolved against the config at play time) plus the URL as fallback.
pub fn preset_location(p: &Preset) -> String {
    let mut j = format!(
        "{{\"slot\":{},\"name\":{},\"streamUrl\":{}",
        p.slot,
        json::escape(&p.name),
        json::escape(&p.url)
    );
    if !p.image.is_empty() {
        j.push_str(&format!(",\"imageUrl\":{}", json::escape(&p.image)));
    }
    j.push('}');
    b64::encode_url(j.as_bytes())
}

pub fn preset_xml(p: &Preset) -> String {
    format!(
        "<preset id=\"{}\"><ContentItem source=\"LOCAL_INTERNET_RADIO\" sourceAccount=\"\" type=\"stationurl\" location=\"{}\" isPresetable=\"true\"><itemName>{}</itemName></ContentItem></preset>",
        p.slot,
        xml_escape(&preset_location(p)),
        xml_escape(&p.name)
    )
}

/// The `location` for a transient "play now" item: base64url JSON with just the
/// stream URL (and name/image), and NO `slot` — so the orion resolve uses the
/// embedded URL directly instead of looking a slot up in the config.
pub fn play_location(name: &str, url: &str, image: &str) -> String {
    let mut j = format!(
        "{{\"name\":{},\"streamUrl\":{}",
        json::escape(name),
        json::escape(url)
    );
    if !image.is_empty() {
        j.push_str(&format!(",\"imageUrl\":{}", json::escape(image)));
    }
    j.push('}');
    b64::encode_url(j.as_bytes())
}

/// Plays a station on the speaker immediately via `POST /select`, WITHOUT storing
/// it as a preset. The speaker resolves the embedded `location` back through the
/// bridge's orion endpoint — the same playback path a preset button press takes.
pub fn play_now(cfg: &Config, name: &str, url: &str, image: &str) -> Result<(), String> {
    let xml = format!(
        "<ContentItem source=\"LOCAL_INTERNET_RADIO\" sourceAccount=\"\" type=\"stationurl\" location=\"{}\" isPresetable=\"true\"><itemName>{}</itemName></ContentItem>",
        xml_escape(&play_location(name, url, image)),
        xml_escape(name)
    );
    let (status, body) = http_call(&cfg.speaker_api, "POST", "/select", Some(&xml))?;
    if status != 200 || body.contains("<errors") || body.contains("<error ") {
        let snippet: String = body.chars().take(200).collect();
        return Err(format!("select -> HTTP {status}: {snippet}"));
    }
    info!("play now: '{name}' -> {url}");
    Ok(())
}

/// Reads the speaker's current play state: `(playStatus, streamUrl)`, where
/// `streamUrl` is decoded from the now-playing item's `location` (empty if it is
/// not one of our items). The station UI polls this to keep the loading spinner
/// up until the station it started actually reaches `PLAY_STATE`.
pub fn now_playing(cfg: &Config) -> Result<(String, String), String> {
    let (status, body) = http_call(&cfg.speaker_api, "GET", "/now_playing", None)?;
    if status != 200 {
        return Err(format!("GET /now_playing -> HTTP {status}"));
    }
    Ok(parse_now_playing(&body))
}

/// Pulls `(playStatus, streamUrl)` out of a `/now_playing` XML body. `streamUrl`
/// is decoded from the item's `location`; empty when it is not one of our items.
fn parse_now_playing(body: &str) -> (String, String) {
    let play_status = body
        .find("<playStatus>")
        .and_then(|i| {
            let s = &body[i + 12..];
            s.find("</playStatus>").map(|e| s[..e].to_string())
        })
        .unwrap_or_default();
    let stream_url = attr(body, "location")
        .and_then(|loc| {
            let text = String::from_utf8(b64::decode(&loc)?).ok()?;
            let obj = json::parse_object(&text)?;
            json::get_str(&obj, "streamUrl").map(str::to_string)
        })
        .unwrap_or_default();
    (play_status, stream_url)
}

#[derive(Debug, PartialEq)]
pub struct SpeakerPreset {
    pub slot: u8,
    pub location: String,
    pub name: String,
}

/// Reads the speaker's current presets (`GET /presets`).
fn get_presets(cfg: &Config) -> Result<Vec<SpeakerPreset>, String> {
    let (status, body) = http_call(&cfg.speaker_api, "GET", "/presets", None)?;
    if status != 200 {
        return Err(format!("GET /presets -> HTTP {status}"));
    }
    Ok(parse_presets(&body))
}

/// Writes config presets that differ from the speaker's current ones.
/// Presets not listed in the config are left untouched.
fn push_presets(cfg: &Config, current: &[SpeakerPreset]) -> Result<usize, String> {
    let mut written = 0;
    for p in &cfg.presets {
        let loc = preset_location(p);
        if current
            .iter()
            .any(|c| c.slot == p.slot && c.location == loc && c.name == p.name)
        {
            continue;
        }
        let (status, body) = http_call(
            &cfg.speaker_api,
            "POST",
            "/storePreset",
            Some(&preset_xml(p)),
        )?;
        if status != 200 || body.contains("<errors") || body.contains("<error ") {
            let snippet: String = body.chars().take(200).collect();
            return Err(format!(
                "storePreset slot {} -> HTTP {status}: {snippet}",
                p.slot
            ));
        }
        info!("preset {} set to '{}'", p.slot, p.name);
        written += 1;
    }
    Ok(written)
}

/// Pushes the config presets to the speaker, writing only the ones that differ.
pub fn sync_presets(cfg: &Config) -> Result<usize, String> {
    let current = get_presets(cfg)?;
    push_presets(cfg, &current)
}

/// True when the bridge runs on the speaker (loopback `speaker_api`). Only then
/// does reconcile import from the speaker; off-device it stays a plain push, so
/// a dev run never rewrites its config from a LAN speaker. Mirrors
/// `server::on_device` / `selfconfig::is_loopback`.
fn on_device(cfg: &Config) -> bool {
    let host = cfg
        .speaker_api
        .rsplit_once(':')
        .map(|(h, _)| h)
        .unwrap_or(&cfg.speaker_api);
    host == "localhost" || host == "::1" || host.starts_with("127.")
}

/// What a reconcile pass did.
pub enum Outcome {
    /// Speaker already had presets, all in our format; the speaker wins and we
    /// mirrored them into the config (`changed` = the file was rewritten).
    Imported {
        imported: Vec<Preset>,
        changed: bool,
    },
    /// Speaker had presets but `skipped` of its `total` are not in the bridge's
    /// format (e.g. Spotify). We can't mirror it faithfully, so — rather than
    /// write a config that drops them (and risk `/full` dropping them from the
    /// buttons) — we left BOTH the config and the speaker untouched.
    LeftForeign { total: usize, skipped: usize },
    /// Speaker was empty (or off-device): we pushed `n` config presets to it.
    Pushed(usize),
}

/// Applies a reconcile outcome: on an import that changed the file, swap the
/// in-memory config to match, so `/full` and `/status` serve the kept presets
/// at once. Returns a short note for the status page / log.
fn apply_outcome(state: &State, cfg: &Config, outcome: Outcome) -> String {
    match outcome {
        Outcome::Imported { imported, changed } => {
            let kept = imported.len();
            if changed {
                let mut new = cfg.clone();
                new.presets = imported;
                state.set_config(new);
            }
            let into_cfg = if changed {
                ", imported into config"
            } else {
                ""
            };
            info!("preset reconcile: kept {kept} preset(s) already on the speaker{into_cfg}");
            format!("kept {kept} preset(s) on the speaker{into_cfg}")
        }
        Outcome::LeftForeign { total, skipped } => {
            info!(
                "preset reconcile: speaker has {total} preset(s), {skipped} not in bridge format; left config and speaker unchanged"
            );
            format!("speaker has {total} preset(s) ({skipped} unrecognised); left as-is")
        }
        Outcome::Pushed(0) => {
            info!("presets already in sync");
            "already in sync".to_string()
        }
        Outcome::Pushed(n) => {
            info!("wrote {n} preset(s) to speaker");
            format!("wrote {n} preset(s)")
        }
    }
}

/// Decodes one speaker preset back into a config `Preset`, or `None` if its
/// `location` is not the bridge's own base64url payload with a usable http(s)
/// `streamUrl` (e.g. a Spotify preset, or an old cloud token we can't resolve).
fn import_preset(sp: &SpeakerPreset) -> Option<Preset> {
    let bytes = b64::decode(&sp.location)?;
    let text = String::from_utf8(bytes).ok()?;
    let obj = json::parse_object(&text)?;
    let url = json::get_str(&obj, "streamUrl").filter(|s| !s.is_empty())?;
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }
    let name = json::get_str(&obj, "name")
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| sp.name.clone());
    Some(Preset {
        slot: sp.slot,
        name: if name.is_empty() {
            format!("Preset {}", sp.slot)
        } else {
            name
        },
        url: url.to_string(),
        image: json::get_str(&obj, "imageUrl").unwrap_or("").to_string(),
    })
}

/// The boot reconcile: let whatever is already on the speaker win.
///
/// If the speaker has any preset (a slot with a NON-EMPTY `location` — an empty
/// or blank element never counts, so we are not fooled by how the firmware
/// represents an empty button), the speaker is authoritative: we mirror its
/// presets into the config (only those we can decode) and push nothing, so we
/// never overwrite stations already on the buttons. Only when the speaker is
/// entirely empty (fresh, flashed, or it lost everything) do we push the config
/// presets to seed it. Reconcile runs once at startup; later syncs are pushes.
///
/// It NEVER writes a config that drops presets: if any occupied slot is not in
/// our format we leave config and speaker untouched, so the config can never be
/// emptied or shrunk by something we couldn't represent. (Empty slots are not
/// "dropped" — a speaker with fewer presets than the config legitimately mirrors
/// to fewer; only UNRECOGNISED presets block the import.)
fn reconcile(cfg: &Config, path: Option<&Path>) -> Result<Outcome, String> {
    let current = get_presets(cfg)?;
    let occupied: Vec<&SpeakerPreset> = current
        .iter()
        .filter(|p| !p.location.trim().is_empty())
        .collect();

    if !on_device(cfg) || occupied.is_empty() {
        // Empty speaker (or off-device): seed it from the config.
        return push_presets(cfg, &current).map(Outcome::Pushed);
    }

    let mut imported: Vec<Preset> = occupied.iter().filter_map(|p| import_preset(p)).collect();
    let skipped = occupied.len() - imported.len();
    if skipped > 0 {
        // The speaker holds presets we can't represent — don't rewrite the
        // config from a partial (or empty) view of it; touch nothing.
        return Ok(Outcome::LeftForeign {
            total: occupied.len(),
            skipped,
        });
    }
    imported.sort_by_key(|p| p.slot);
    let changed = match path {
        Some(p) => config::set_presets(p, &imported).map_err(|e| e.to_string())?,
        None => false,
    };
    Ok(Outcome::Imported { imported, changed })
}

pub fn parse_presets(xml: &str) -> Vec<SpeakerPreset> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<preset ") {
        let after = &rest[start..];
        let end = after.find("</preset>").map_or(after.len(), |e| e + 9);
        let block = &after[..end];
        rest = &after[end..];
        let open_tag = &block[..block.find('>').unwrap_or(block.len())];
        let Some(slot) = attr(open_tag, "id").and_then(|s| s.parse().ok()) else {
            continue;
        };
        let name = block
            .find("<itemName>")
            .and_then(|i| {
                let s = &block[i + 10..];
                s.find("</itemName>").map(|e| xml_unescape(&s[..e]))
            })
            .unwrap_or_default();
        out.push(SpeakerPreset {
            slot,
            location: attr(block, "location").unwrap_or_default(),
            name,
        });
    }
    out
}

fn attr(s: &str, name: &str) -> Option<String> {
    let pat = format!(" {name}=\"");
    let i = s.find(&pat)? + pat.len();
    let e = s[i..].find('"')?;
    Some(xml_unescape(&s[i..i + e]))
}

fn xml_unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(semi) = rest.find(';').filter(|&p| p <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..semi];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => ent
                .strip_prefix("#x")
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| ent.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Minimal HTTP/1.1 client for the speaker's local API.
pub fn http_call(
    addr: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<(u16, String), String> {
    let sock = addr
        .to_socket_addrs()
        .map_err(|e| format!("resolve {addr}: {e}"))?
        .next()
        .ok_or_else(|| format!("resolve {addr}: no address"))?;
    let mut s = TcpStream::connect_timeout(&sock, CONNECT_TIMEOUT)
        .map_err(|e| format!("connect {addr}: {e}"))?;
    let _ = s.set_read_timeout(Some(IO_TIMEOUT));
    let _ = s.set_write_timeout(Some(IO_TIMEOUT));

    let mut req =
        format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAccept: */*\r\n");
    if let Some(b) = body {
        req.push_str(&format!(
            "Content-Type: application/xml\r\nContent-Length: {}\r\n",
            b.len()
        ));
    }
    req.push_str("\r\n");
    req.push_str(body.unwrap_or(""));
    s.write_all(req.as_bytes())
        .map_err(|e| format!("write {addr}: {e}"))?;

    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    loop {
        let n = s.read(&mut tmp).map_err(|e| format!("read {addr}: {e}"))?;
        buf.extend_from_slice(&tmp[..n]);
        if let Some((status, body)) = parse_response(&buf, n == 0)? {
            return Ok((status, String::from_utf8_lossy(&body).into_owned()));
        }
        if buf.len() > MAX_RESPONSE {
            return Err(format!("{method} {path}: response too large"));
        }
    }
}

/// Returns `Ok(None)` while the response is incomplete.
fn parse_response(buf: &[u8], eof: bool) -> Result<Option<(u16, Vec<u8>)>, String> {
    let incomplete = |what: &str| {
        if eof {
            Err(format!("connection closed with incomplete {what}"))
        } else {
            Ok(None)
        }
    };
    let Some(head_end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
        return incomplete("response head");
    };
    let head = String::from_utf8_lossy(&buf[..head_end]);
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or("malformed status line")?;
    let mut content_length = None;
    let mut chunked = false;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            let (k, v) = (k.trim(), v.trim());
            if k.eq_ignore_ascii_case("content-length") {
                content_length = v.parse::<usize>().ok();
            } else if k.eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            }
        }
    }
    let body = &buf[head_end + 4..];
    if chunked {
        return match decode_chunked(body)? {
            Some(b) => Ok(Some((status, b))),
            None => incomplete("chunked body"),
        };
    }
    match content_length {
        Some(cl) if body.len() >= cl => Ok(Some((status, body[..cl].to_vec()))),
        Some(_) => incomplete("body"),
        None if eof => Ok(Some((status, body.to_vec()))),
        None => Ok(None),
    }
}

fn decode_chunked(mut data: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let mut out = Vec::new();
    loop {
        let Some(eol) = data.windows(2).position(|w| w == b"\r\n") else {
            return Ok(None);
        };
        let line = String::from_utf8_lossy(&data[..eol]);
        let size_str = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_str, 16).map_err(|_| "bad chunk size")?;
        data = &data[eol + 2..];
        if size == 0 {
            return Ok(Some(out));
        }
        if data.len() < size + 2 {
            return Ok(None);
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size + 2..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routes;
    use std::net::TcpListener;
    use std::sync::Mutex;

    fn preset(slot: u8, name: &str, url: &str) -> Preset {
        Preset {
            slot,
            name: name.into(),
            url: url.into(),
            image: String::new(),
        }
    }

    #[test]
    fn location_resolves_back_through_orion() {
        let p = preset(3, "Rix & Co", "https://fm01-ice.stream.khz.se/fm01_aac");
        let cfg = Config {
            presets: vec![p.clone()],
            ..Config::default()
        };
        let st = routes::resolve_station(&preset_location(&p), &cfg).unwrap();
        assert_eq!(st.stream_url, p.url);
        assert_eq!(st.name, "Rix & Co");
        // Without the slot in config, the embedded URL still works.
        let st = routes::resolve_station(&preset_location(&p), &Config::default()).unwrap();
        assert_eq!(st.stream_url, p.url);
    }

    #[test]
    fn parses_speaker_presets_xml() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8" ?><presets><preset id="1" createdOn="1" updatedOn="2"><ContentItem source="LOCAL_INTERNET_RADIO" type="stationurl" location="abc&amp;d" sourceAccount="" isPresetable="true"><itemName>P1 &amp; more</itemName></ContentItem></preset><preset id="2"><ContentItem source="SPOTIFY" location="spotify:x"><itemName>Mix</itemName></ContentItem></preset></presets>"#;
        let ps = parse_presets(xml);
        assert_eq!(
            ps,
            vec![
                SpeakerPreset {
                    slot: 1,
                    location: "abc&d".into(),
                    name: "P1 & more".into()
                },
                SpeakerPreset {
                    slot: 2,
                    location: "spotify:x".into(),
                    name: "Mix".into()
                },
            ]
        );
    }

    #[test]
    fn xml_unescape_entities() {
        assert_eq!(xml_unescape("a&lt;b&#65;&#x42;&bogus;&"), "a<bAB&bogus;&");
    }

    #[test]
    fn chunked_and_length_responses() {
        let r = parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2;x\r\nde\r\n0\r\n\r\n", false).unwrap();
        assert_eq!(r, Some((200, b"abcde".to_vec())));
        assert_eq!(
            parse_response(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nab",
                false
            )
            .unwrap(),
            None
        );
        assert_eq!(
            parse_response(b"HTTP/1.1 404 NF\r\nContent-Length: 2\r\n\r\nhi", false).unwrap(),
            Some((404, b"hi".to_vec()))
        );
        assert_eq!(
            parse_response(b"HTTP/1.0 200 OK\r\n\r\nrest", true).unwrap(),
            Some((200, b"rest".to_vec()))
        );
        assert!(parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nhi", true).is_err());
    }

    /// Fake speaker: slot 1 already correct, slot 2 outdated.
    #[test]
    fn sync_writes_only_changed_presets() {
        let p1 = preset(1, "P1", "https://live1.sr.se/p1-aac-320");
        let p2 = preset(2, "P2", "https://live1.sr.se/p2-aac-320");
        let presets_xml = format!(
            "<presets>{}<preset id=\"2\"><ContentItem location=\"old\"><itemName>P2</itemName></ContentItem></preset></presets>",
            preset_xml(&p1)
        );

        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let posted = Arc::new(Mutex::new(Vec::<String>::new()));
        let posted2 = posted.clone();
        thread::spawn(move || {
            for s in l.incoming() {
                let mut conn = crate::http::Conn::new(s.unwrap());
                let req = conn.read_request().unwrap().unwrap();
                let resp = if req.method == "GET" && req.path == "/presets" {
                    // Exercise chunked decoding in the client.
                    let body = presets_xml.clone();
                    let raw = format!(
                        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n",
                        body.len()
                    );
                    conn.stream.write_all(raw.as_bytes()).unwrap();
                    continue;
                } else {
                    posted2
                        .lock()
                        .unwrap()
                        .push(String::from_utf8(req.body.clone()).unwrap());
                    crate::http::Response::new(200).body("<presets/>")
                };
                conn.write_response(&resp, false, false).unwrap();
            }
        });

        let cfg = Config {
            speaker_api: addr,
            presets: vec![p1, p2.clone()],
            ..Config::default()
        };
        assert_eq!(sync_presets(&cfg).unwrap(), 1);
        let posted = posted.lock().unwrap();
        assert_eq!(posted.len(), 1);
        assert_eq!(posted[0], preset_xml(&p2));
    }

    /// A fake speaker that serves `presets_xml` on `GET /presets` and records the
    /// body of every other request (e.g. `POST /storePreset`). Returns its
    /// loopback address and the recorder.
    fn fake_speaker(presets_xml: String) -> (String, Arc<Mutex<Vec<String>>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let posted = Arc::new(Mutex::new(Vec::<String>::new()));
        let rec = posted.clone();
        thread::spawn(move || {
            for s in l.incoming() {
                let mut conn = crate::http::Conn::new(s.unwrap());
                let req = match conn.read_request() {
                    Ok(Some(r)) => r,
                    _ => continue,
                };
                let resp = if req.method == "GET" && req.path == "/presets" {
                    crate::http::Response::new(200).body(presets_xml.clone())
                } else {
                    rec.lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&req.body).into_owned());
                    crate::http::Response::new(200).body("<presets/>")
                };
                let _ = conn.write_response(&resp, false, false);
            }
        });
        (addr, posted)
    }

    #[test]
    fn import_preset_decodes_our_format_and_skips_foreign() {
        // Our own format round-trips back to a Preset.
        let p = preset(
            3,
            "Rockklassiker",
            "https://live1.sr.se/rockklassiker-aac-320",
        );
        let sp = SpeakerPreset {
            slot: 3,
            location: preset_location(&p),
            name: "Rockklassiker".into(),
        };
        assert_eq!(import_preset(&sp), Some(p));

        // A Spotify-style location is not base64url-of-our-JSON -> skipped.
        let spotify = SpeakerPreset {
            slot: 4,
            location: "spotify:playlist:x".into(),
            name: "My Mix".into(),
        };
        assert_eq!(import_preset(&spotify), None);

        // Decodable JSON but no usable streamUrl -> skipped.
        let no_url = SpeakerPreset {
            slot: 5,
            location: b64::encode_url(br#"{"slot":5,"name":"x"}"#),
            name: "x".into(),
        };
        assert_eq!(import_preset(&no_url), None);
    }

    #[test]
    fn play_location_carries_the_url_but_no_slot() {
        let loc = play_location("BBC World", "https://stream.example/bbc", "");
        let text = String::from_utf8(b64::decode(&loc).unwrap()).unwrap();
        let obj = json::parse_object(&text).unwrap();
        assert_eq!(
            json::get_str(&obj, "streamUrl"),
            Some("https://stream.example/bbc")
        );
        assert_eq!(json::get_str(&obj, "name"), Some("BBC World"));
        // No slot -> orion resolves to the embedded URL, never a config preset.
        assert!(json::get_num(&obj, "slot").is_none());
    }

    #[test]
    fn play_now_selects_a_content_item_without_storing_a_preset() {
        let (addr, posted) = fake_speaker("<presets/>".into());
        let cfg = Config {
            speaker_api: addr,
            ..Config::default()
        };
        play_now(&cfg, "BBC World", "https://stream.example/bbc", "").unwrap();
        let posted = posted.lock().unwrap();
        assert_eq!(posted.len(), 1);
        let body = &posted[0];
        assert!(body.contains("<ContentItem"), "{body}");
        assert!(body.contains("source=\"LOCAL_INTERNET_RADIO\""), "{body}");
        assert!(body.contains("<itemName>BBC World</itemName>"), "{body}");
        // A transient play is NOT a stored preset.
        assert!(!body.contains("<preset"), "{body}");
    }

    #[test]
    fn now_playing_extracts_status_and_decodes_stream_url() {
        let loc = play_location("BBC World", "https://stream.example/bbc", "");
        let xml = format!(
            "<nowPlaying><ContentItem source=\"LOCAL_INTERNET_RADIO\" location=\"{loc}\"><itemName>BBC World</itemName></ContentItem><playStatus>PLAY_STATE</playStatus></nowPlaying>"
        );
        assert_eq!(
            parse_now_playing(&xml),
            (
                "PLAY_STATE".to_string(),
                "https://stream.example/bbc".to_string()
            )
        );
        // A foreign item (non-decodable location) yields an empty stream URL.
        let foreign = "<nowPlaying><ContentItem location=\"spotify:track:x\"/><playStatus>BUFFERING_STATE</playStatus></nowPlaying>";
        assert_eq!(
            parse_now_playing(foreign),
            ("BUFFERING_STATE".to_string(), String::new())
        );
    }

    #[test]
    fn reconcile_keeps_speaker_presets_and_pushes_nothing() {
        // Speaker already has two presets in our format.
        let a = preset(1, "P1", "https://live1.sr.se/p1-aac-320");
        let b = preset(2, "P3", "https://live1.sr.se/p3-aac-320");
        let xml = format!("<presets>{}{}</presets>", preset_xml(&a), preset_xml(&b));
        let (addr, posted) = fake_speaker(xml);

        // Config carries different defaults; the speaker must win.
        let cfg = Config {
            speaker_api: addr,
            presets: vec![preset(1, "default", "https://x/d")],
            ..Config::default()
        };
        match reconcile(&cfg, None).unwrap() {
            Outcome::Imported { imported, changed } => {
                assert_eq!(imported, vec![a, b]);
                assert!(!changed); // path = None, so no file write
            }
            other => panic!("should have imported: {}", other.label()),
        }
        assert!(
            posted.lock().unwrap().is_empty(),
            "must not write to speaker"
        );
    }

    #[test]
    fn reconcile_leaves_unrecognised_presets_and_never_empties_config() {
        // Speaker has a preset in a format we can't decode (Spotify).
        let xml = "<presets><preset id=\"1\"><ContentItem source=\"SPOTIFY\" location=\"spotify:playlist:x\"><itemName>My Mix</itemName></ContentItem></preset></presets>";
        let (addr, posted) = fake_speaker(xml.into());
        let cfg = Config {
            speaker_api: addr,
            presets: vec![preset(1, "P1", "https://live1.sr.se/p1-aac-320")],
            ..Config::default()
        };
        match reconcile(&cfg, None).unwrap() {
            Outcome::LeftForeign { total, skipped } => assert_eq!((total, skipped), (1, 1)),
            other => panic!("should have left foreign alone: {}", other.label()),
        }
        // The point: nothing pushed, and the config is never emptied/shrunk.
        assert!(posted.lock().unwrap().is_empty());
    }

    #[test]
    fn reconcile_pushes_when_speaker_is_empty() {
        let (addr, posted) = fake_speaker("<presets/>".into());
        let cfg = Config {
            speaker_api: addr,
            presets: vec![
                preset(1, "P1", "https://live1.sr.se/p1-aac-320"),
                preset(2, "P2", "https://live1.sr.se/p2-aac-320"),
            ],
            ..Config::default()
        };
        assert_eq!(reconcile(&cfg, None).unwrap().pushed(), Some(2));
        assert_eq!(posted.lock().unwrap().len(), 2);
    }

    #[test]
    fn reconcile_treats_blank_location_as_empty_slot() {
        // An empty-string location must NOT count as "the speaker has presets".
        let xml = "<presets><preset id=\"3\"><ContentItem location=\"\"><itemName></itemName></ContentItem></preset></presets>";
        let (addr, posted) = fake_speaker(xml.into());
        let cfg = Config {
            speaker_api: addr,
            presets: vec![preset(1, "P1", "https://live1.sr.se/p1-aac-320")],
            ..Config::default()
        };
        // Blank slot ignored -> speaker counts as empty -> we push.
        assert_eq!(reconcile(&cfg, None).unwrap().pushed(), Some(1));
        assert_eq!(posted.lock().unwrap().len(), 1);
    }

    impl Outcome {
        fn pushed(&self) -> Option<usize> {
            match self {
                Outcome::Pushed(n) => Some(*n),
                _ => None,
            }
        }

        fn label(&self) -> &'static str {
            match self {
                Outcome::Imported { .. } => "Imported",
                Outcome::LeftForeign { .. } => "LeftForeign",
                Outcome::Pushed(_) => "Pushed",
            }
        }
    }
}
