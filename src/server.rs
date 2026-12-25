//! TCP accept loop, per-connection threads and config hot reload.

use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use crate::config::{self, Config};
use crate::http::{Conn, Request, Response};
use crate::{json, routes, selfconfig, speaker, status};

const MAX_CONNECTIONS: usize = 16;
const MAX_REQUESTS_PER_CONN: usize = 100;
const IO_TIMEOUT: Duration = Duration::from_secs(15);
const THREAD_STACK: usize = 128 * 1024;
const RELOAD_POLL: Duration = Duration::from_secs(5);

pub struct State {
    config: RwLock<Arc<Config>>,
    active: AtomicUsize,
    pub stats: status::Stats,
    pub state_dir: PathBuf,
    pub config_path: Option<PathBuf>,
    started: Instant,
}

impl State {
    pub fn new(cfg: Config, state_dir: PathBuf, config_path: Option<PathBuf>) -> State {
        State {
            config: RwLock::new(Arc::new(cfg)),
            active: AtomicUsize::new(0),
            stats: status::Stats::default(),
            state_dir,
            config_path,
            started: Instant::now(),
        }
    }

    pub fn uptime_secs(&self) -> u64 {
        self.started.elapsed().as_secs()
    }

    pub fn config(&self) -> Arc<Config> {
        self.config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_config(&self, cfg: Config) {
        *self.config.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(cfg);
    }
}

pub fn run(cfg: Config, path: Option<PathBuf>) -> std::io::Result<()> {
    let listener = TcpListener::bind(&cfg.listen).map_err(|e| {
        std::io::Error::new(e.kind(), format!("cannot listen on {}: {e}", cfg.listen))
    })?;
    info!(
        "bose-bridge {} listening on {} ({} presets)",
        crate::VERSION,
        cfg.listen,
        cfg.presets.len()
    );
    let sc_cfg = cfg.clone();
    // Circuit-breaker state lives next to the config (persists across reboots).
    let sc_dir = path
        .as_ref()
        .and_then(|p| p.parent())
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("/mnt/nv/bose-bridge"));
    let state = Arc::new(State::new(cfg, sc_dir.clone(), path.clone()));
    let sync = speaker::SyncWorker::start(state.clone());
    sync.trigger();
    // Point the speaker at this bridge and activate it, when running on-device.
    // Self-config re-syncs presets after it bounces the cloud daemon (the bounce
    // wipes them), so it needs a handle to the sync worker.
    let sc_sync = sync.clone();
    thread::Builder::new()
        .name("self-config".into())
        .stack_size(THREAD_STACK)
        .spawn(move || selfconfig::run(&sc_cfg, &sc_dir, &sc_sync))?;
    if let Some(p) = path {
        let (st, sy) = (state.clone(), sync.clone());
        thread::Builder::new()
            .name("config-watch".into())
            .stack_size(THREAD_STACK)
            .spawn(move || watch_config(&st, &p, &sy))?;
    }
    serve(listener, state)
}

pub fn serve(listener: TcpListener, state: Arc<State>) -> std::io::Result<()> {
    for conn in listener.incoming() {
        let stream = match conn {
            Ok(s) => s,
            Err(e) => {
                warn!("accept failed: {e}");
                thread::sleep(Duration::from_millis(100));
                continue;
            }
        };
        if state.active.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
            debug!("too many connections, dropping one");
            continue;
        }
        state.active.fetch_add(1, Ordering::SeqCst);
        let st = state.clone();
        let spawned = thread::Builder::new()
            .stack_size(THREAD_STACK)
            .spawn(move || {
                handle_conn(stream, &st);
                st.active.fetch_sub(1, Ordering::SeqCst);
            });
        if let Err(e) = spawned {
            state.active.fetch_sub(1, Ordering::SeqCst);
            warn!("cannot spawn connection thread: {e}");
        }
    }
    Ok(())
}

/// True when `speaker_api` points at loopback, i.e. the bridge runs ON the
/// speaker. In that mode the speaker reaches the bridge's Bose cloud-emulation
/// API over loopback too (self-config points it at `http://127.0.0.1:<port>`),
/// so those endpoints are restricted to local peers. Off-device (a dev run
/// where the speaker reaches the bridge over the LAN) nothing is restricted.
fn on_device(cfg: &Config) -> bool {
    let host = cfg
        .speaker_api
        .rsplit_once(':')
        .map(|(h, _)| h)
        .unwrap_or(&cfg.speaker_api);
    host == "localhost" || host == "::1" || host.starts_with("127.")
}

/// Whether a request to the Bose cloud-emulation API (marge / bmx / orion /
/// registry / account, and the catch-all) is allowed from this peer. The
/// speaker always talks to it over loopback; a non-local peer only reaches it
/// off-device. The human-facing `/status*` and `/stations*` endpoints are
/// matched before this gate and stay reachable from the LAN.
fn cloud_allowed(peer_local: bool, on_device: bool) -> bool {
    peer_local || !on_device
}

fn handle_conn(stream: TcpStream, state: &State) {
    let peer = stream
        .peer_addr()
        .map(|a| a.to_string())
        .unwrap_or_default();
    let peer_local = stream
        .peer_addr()
        .map(|a| a.ip().is_loopback())
        .unwrap_or(false);
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_nodelay(true);
    let mut conn = Conn::new(stream);

    for n in 1..=MAX_REQUESTS_PER_CONN {
        let req = match conn.read_request() {
            Ok(Some(r)) => r,
            Ok(None) => return,
            Err(e) => {
                if e.kind() == std::io::ErrorKind::InvalidData {
                    debug!("bad request from {peer}: {e}");
                    let _ =
                        conn.write_response(&Response::text(400, "bad request\n"), false, false);
                }
                return;
            }
        };
        let cfg = state.config();
        let resp = match req.path.as_str() {
            // The root serves the landing page to a browser; a speaker (which
            // sends `Accept: */*`) falls through to the bmx registry JSON below.
            "/" if req
                .header("accept")
                .is_some_and(|a| a.contains("text/html")) =>
            {
                Response::new(200)
                    .header("Content-Type", "text/html; charset=utf-8")
                    .body(status::landing(crate::VERSION))
            }
            "/status" => {
                let sc = selfconfig::status(&state.state_dir);
                Response::new(200)
                    .header("Content-Type", "text/html; charset=utf-8")
                    .body(status::html(
                        &state.stats,
                        &cfg,
                        &sc,
                        crate::VERSION,
                        state.uptime_secs(),
                    ))
            }
            "/status.json" => {
                let sc = selfconfig::status(&state.state_dir);
                Response::json(
                    200,
                    status::json(&state.stats, &cfg, &sc, crate::VERSION, state.uptime_secs()),
                )
            }
            "/stations" => Response::new(200)
                .header("Content-Type", "text/html; charset=utf-8")
                .header("Cache-Control", "no-cache")
                .body(status::STATIONS_PAGE.to_string()),
            "/api/presets" => {
                if req.method == "GET" {
                    Response::json(200, status::presets_json(&cfg))
                } else {
                    Response::text(405, "method not allowed\n")
                }
            }
            "/api/preset" => {
                if req.method == "POST" {
                    api_save_preset(&req, state)
                } else {
                    Response::text(405, "method not allowed\n")
                }
            }
            "/api/play" => {
                if req.method == "POST" {
                    api_play(&req, state)
                } else {
                    Response::text(405, "method not allowed\n")
                }
            }
            "/api/now_playing" => {
                if req.method == "GET" {
                    api_now_playing(state)
                } else {
                    Response::text(405, "method not allowed\n")
                }
            }
            _ => {
                if !cloud_allowed(peer_local, on_device(&cfg)) {
                    debug!(
                        "{peer} {} {} -> 403 (cloud API is loopback-only on the speaker)",
                        req.method, req.path
                    );
                    Response::text(403, "forbidden: on-speaker endpoint is loopback-only\n")
                } else {
                    let r = routes::handle(&req, &cfg);
                    state.stats.record(&req.path);
                    r
                }
            }
        };
        debug!(
            "{peer} {} {}{}{} -> {}",
            req.method,
            req.path,
            if req.query.is_empty() { "" } else { "?" },
            req.query,
            resp.status
        );
        let keep_alive = req.keep_alive && n < MAX_REQUESTS_PER_CONN;
        if conn
            .write_response(&resp, req.method == "HEAD", keep_alive)
            .is_err()
            || !keep_alive
        {
            return;
        }
    }
}

/// Handles `GET /api/now_playing`: mirrors the speaker's play state so the
/// station page can keep its loading spinner up until the station it started
/// actually plays. Returns `{playStatus, streamUrl}`.
fn api_now_playing(state: &State) -> Response {
    let cfg = state.config();
    match crate::speaker::now_playing(&cfg) {
        Ok((play_status, stream_url)) => Response::json(
            200,
            format!(
                "{{\"playStatus\":{},\"streamUrl\":{}}}\n",
                json::escape(&play_status),
                json::escape(&stream_url)
            ),
        ),
        Err(e) => Response::json(
            502,
            format!("{{\"error\":{}}}\n", json::escape(&e.to_string())),
        ),
    }
}

/// Handles `POST /api/play` from the station page: `{name,url}`. Plays the
/// station on the speaker right now (via `POST :8090/select`) without saving it
/// to a preset button. Returns `{ok:true}` / `{ok:false,error:...}`.
fn api_play(req: &Request, state: &State) -> Response {
    let cfg = state.config();
    let body = String::from_utf8_lossy(&req.body);
    let Some(obj) = json::parse_object(&body) else {
        return Response::json(400, "{\"ok\":false,\"error\":\"invalid JSON body\"}\n");
    };
    let name = json::get_str(&obj, "name").unwrap_or("").to_string();
    let url = json::get_str(&obj, "url").unwrap_or("").to_string();
    let image = json::get_str(&obj, "image").unwrap_or("").to_string();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Response::json(400, "{\"ok\":false,\"error\":\"url must be http(s)\"}\n");
    }
    match crate::speaker::play_now(&cfg, &name, &url, &image) {
        Ok(()) => {
            info!("station UI: play now '{name}' -> {url}");
            Response::json(200, "{\"ok\":true}\n")
        }
        Err(e) => {
            warn!("station UI: play failed: {e}");
            Response::json(
                400,
                format!(
                    "{{\"ok\":false,\"error\":{}}}\n",
                    json::escape(&e.to_string())
                ),
            )
        }
    }
}

/// Handles `POST /api/preset` from the station page: `{slot,name,url}`. Writes
/// the preset into the YAML config file (only the `presets:` block changes);
/// the config watcher then reloads it and the preset sync pushes it to the
/// speaker. Returns a small JSON `{ok:true}` / `{ok:false,error:...}`.
fn api_save_preset(req: &Request, state: &State) -> Response {
    let Some(path) = &state.config_path else {
        return Response::json(
            409,
            "{\"ok\":false,\"error\":\"no config file to write to\"}\n",
        );
    };
    let body = String::from_utf8_lossy(&req.body);
    let Some(obj) = json::parse_object(&body) else {
        return Response::json(400, "{\"ok\":false,\"error\":\"invalid JSON body\"}\n");
    };
    let slot = json::get_num(&obj, "slot").unwrap_or(0.0);
    let name = json::get_str(&obj, "name").unwrap_or("").to_string();
    let url = json::get_str(&obj, "url").unwrap_or("").to_string();
    if slot.fract() != 0.0 || !(1.0..=config::MAX_SLOT as f64).contains(&slot) {
        return Response::json(
            400,
            format!(
                "{{\"ok\":false,\"error\":\"slot must be 1-{}\"}}\n",
                config::MAX_SLOT
            ),
        );
    }
    match config::update_preset(path, slot as u8, &name, &url) {
        Ok(()) => {
            info!("station UI: set preset {} -> {} ({url})", slot as u8, name);
            Response::json(200, "{\"ok\":true}\n")
        }
        Err(e) => {
            warn!("station UI: preset save failed: {e}");
            Response::json(
                400,
                format!(
                    "{{\"ok\":false,\"error\":{}}}\n",
                    json::escape(&e.to_string())
                ),
            )
        }
    }
}

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

fn watch_config(state: &State, path: &Path, sync: &speaker::SyncWorker) {
    let mut last = mtime(path);
    loop {
        thread::sleep(RELOAD_POLL);
        let now = mtime(path);
        if now == last {
            continue;
        }
        last = now;
        match config::load(path) {
            Ok(new) => {
                let old = state.config();
                if *old == new {
                    continue;
                }
                if new.listen != old.listen {
                    warn!("'listen' changed; restart bose-bridge to apply it");
                }
                crate::log::set_debug(new.debug);
                info!("config reloaded ({} presets)", new.presets.len());
                state.set_config(new);
                sync.trigger();
            }
            Err(e) => warn!("config reload failed, keeping previous config: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    fn start() -> std::net::SocketAddr {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let state = Arc::new(State::new(
            Config::default(),
            std::path::PathBuf::from("."),
            None,
        ));
        thread::spawn(move || serve(l, state));
        addr
    }

    fn roundtrip(addr: std::net::SocketAddr, raw: &str) -> String {
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(raw.as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn serves_over_tcp_with_keep_alive() {
        let addr = start();
        let out = roundtrip(
            addr,
            "GET /healthz HTTP/1.1\r\nHost: x\r\n\r\nGET /bmx/registry/v1/services HTTP/1.1\r\nHost: 10.0.0.5:8181\r\nConnection: close\r\n\r\n",
        );
        assert_eq!(out.matches("HTTP/1.1 200 OK").count(), 2, "{out}");
        assert!(out.contains("Connection: keep-alive"));
        assert!(out.contains("http://10.0.0.5:8181/orion/station"));
    }

    #[test]
    fn cloud_gate_only_restricts_on_device() {
        // On the speaker (speaker_api loopback): local peers in, LAN peers out.
        let dev = Config::default(); // speaker_api 127.0.0.1:8090
        assert!(on_device(&dev));
        assert!(cloud_allowed(true, on_device(&dev)));
        assert!(!cloud_allowed(false, on_device(&dev)));
        // Off-device (speaker reaches the bridge over the LAN): nothing gated.
        let off = Config {
            speaker_api: "192.168.1.50:8090".into(),
            ..Config::default()
        };
        assert!(!on_device(&off));
        assert!(cloud_allowed(false, on_device(&off)));
    }

    #[test]
    fn root_serves_landing_to_browser_and_json_to_speaker() {
        let addr = start();
        let html = roundtrip(
            addr,
            "GET / HTTP/1.1\r\nHost: x\r\nAccept: text/html\r\nConnection: close\r\n\r\n",
        );
        assert!(html.contains("HTTP/1.1 200 OK"), "{html}");
        assert!(html.contains("text/html"), "{html}");
        assert!(html.contains("Station browser"), "{html}");
        assert!(html.contains("href=\"/stations\""), "{html}");
        assert!(html.contains("href=\"/status\""), "{html}");
        // A speaker sends Accept: */* and still gets the bmx registry JSON.
        let json = roundtrip(
            addr,
            "GET / HTTP/1.1\r\nHost: x\r\nAccept: */*\r\nConnection: close\r\n\r\n",
        );
        assert!(json.contains("application/json"), "{json}");
        assert!(json.contains("bmx_services"), "{json}");
    }

    #[test]
    fn bad_request_gets_400() {
        let addr = start();
        let out = roundtrip(addr, "NONSENSE\r\n\r\n");
        assert!(out.starts_with("HTTP/1.1 400"), "{out}");
    }

    #[test]
    fn head_has_no_body() {
        let addr = start();
        let out = roundtrip(addr, "HEAD /healthz HTTP/1.0\r\n\r\n");
        assert!(out.contains("Content-Length: 2"));
        assert!(out.ends_with("\r\n\r\n"), "{out}");
    }
}
