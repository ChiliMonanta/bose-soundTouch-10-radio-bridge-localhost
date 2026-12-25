//! Bridge status: request counters and a small human-readable status page
//! (`/status`) plus a machine-readable `/status.json`. Cheap: a few atomics and
//! one short mutexed string; the self-config breaker state is read from disk at
//! render time.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use crate::config::Config;
use crate::json;
use crate::routes::xml_escape;
use crate::selfconfig::SelfConfigStatus;

/// The station-browser page (shared source with the prototype), served at
/// `/stations`. The page falls back to defaults when `/api/presets` is absent,
/// so the same file also works standalone.
pub const STATIONS_PAGE: &str = include_str!("../web/station-browser.html");

/// Current presets as JSON for the station page: `{"channels":[{slot,name,url}]}`.
pub fn presets_json(cfg: &Config) -> String {
    let items: Vec<String> = cfg
        .presets
        .iter()
        .map(|p| {
            format!(
                "{{\"slot\":{},\"name\":{},\"url\":{}}}",
                p.slot,
                json::escape(&p.name),
                json::escape(&p.url)
            )
        })
        .collect();
    format!("{{\"channels\":[{}]}}\n", items.join(","))
}

/// The landing page served at `/` to a browser (a speaker gets the bmx registry
/// JSON there instead). A plain hub: links to the two human pages, no menu.
pub fn landing(version: &str) -> String {
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>bose-bridge</title>
<style>
:root{{color-scheme:dark}}
*{{box-sizing:border-box}}
body{{margin:0;min-height:100vh;display:grid;place-items:center;
background:radial-gradient(1200px 800px at 70% -10%,#16202e,#0b0e13);
color:#e6edf3;font:15px/1.5 system-ui,-apple-system,Segoe UI,Roboto,sans-serif;padding:28px}}
.wrap{{width:100%;max-width:560px}}
h1{{font-size:1.6rem;margin:0 0 2px}}
.v{{color:#5c6b7a;font-size:1rem;font-weight:400}}
.sub{{color:#8b98a9;margin:0 0 26px;font-size:.9rem}}
.cards{{display:grid;gap:14px}}
a.card{{display:block;text-decoration:none;color:inherit;background:#121722;
border:1px solid #223049;border-radius:14px;padding:18px 20px;transition:border-color .15s,background .15s}}
a.card:hover{{border-color:#315d8f;background:#16202e}}
a.card .t{{font-size:1.05rem;font-weight:600}}
a.card .d{{color:#8b98a9;font-size:.86rem;margin-top:2px}}
.foot{{color:#5c6b7a;font-size:.78rem;margin-top:22px}}
</style></head>
<body><div class="wrap">
<h1>bose-bridge <span class="v">v{version}</span></h1>
<p class="sub">On-speaker radio bridge for the Bose SoundTouch&nbsp;10.</p>
<div class="cards">
<a class="card" href="/stations"><div class="t">Station browser &rarr;</div>
<div class="d">Search web radio and assign stations to the preset buttons (1&ndash;6).</div></a>
<a class="card" href="/status"><div class="t">Status &rarr;</div>
<div class="d">What the bridge is doing: self-config, request counts, current presets.</div></a>
</div>
<p class="foot">Press a preset button on the speaker to play.</p>
</div></body></html>
"#,
        version = esc(version),
    )
}

#[derive(Default)]
pub struct Stats {
    pub total: AtomicU64,
    pub marge: AtomicU64,
    pub orion: AtomicU64,
    pub registry: AtomicU64,
    pub other: AtomicU64,
    last_sync: Mutex<String>,
}

impl Stats {
    /// Counts one handled request, bucketed by what the speaker asked for.
    pub fn record(&self, path: &str) {
        self.total.fetch_add(1, Ordering::Relaxed);
        let bucket = if path.contains("orion") {
            &self.orion
        } else if path.contains("/streaming") {
            &self.marge
        } else if path.contains("registry/v1/services") || path == "/" {
            &self.registry
        } else {
            &self.other
        };
        bucket.fetch_add(1, Ordering::Relaxed);
    }

    pub fn set_last_sync(&self, s: String) {
        *self.last_sync.lock().unwrap_or_else(|e| e.into_inner()) = s;
    }

    fn last_sync(&self) -> String {
        self.last_sync
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn get(&self, c: &AtomicU64) -> u64 {
        c.load(Ordering::Relaxed)
    }
}

fn fmt_uptime(secs: u64) -> String {
    let (d, h, m, s) = (
        secs / 86400,
        (secs % 86400) / 3600,
        (secs % 3600) / 60,
        secs % 60,
    );
    if d > 0 {
        format!("{d}d {h}h {m}m")
    } else if h > 0 {
        format!("{h}h {m}m {s}s")
    } else {
        format!("{m}m {s}s")
    }
}

fn esc(s: &str) -> String {
    xml_escape(s)
}

/// The self-config line: healthy / disabled / gave up, with the detail.
fn selfconfig_summary(sc: &SelfConfigStatus) -> (String, String, String) {
    // (css class, short label, detail)
    if sc.disabled {
        (
            "warn".into(),
            "disabled".into(),
            "self-config turned off (selfconfig.off present)".into(),
        )
    } else if sc.gave_up {
        (
            "bad".into(),
            "GAVE UP".into(),
            sc.failed_note.clone().unwrap_or_else(|| {
                format!("circuit breaker tripped after {} attempts", sc.attempts)
            }),
        )
    } else if sc.attempts == 0 {
        (
            "ok".into(),
            "ok".into(),
            "configured / nothing to do".into(),
        )
    } else {
        (
            "warn".into(),
            format!("retrying {}/{}", sc.attempts, sc.max),
            "activation attempted; not yet confirmed stable".into(),
        )
    }
}

pub fn json(
    stats: &Stats,
    cfg: &Config,
    sc: &SelfConfigStatus,
    version: &str,
    uptime_secs: u64,
) -> String {
    format!(
        concat!(
            "{{\"version\":{v},\"uptimeSeconds\":{up},\"listen\":{listen},",
            "\"speakerApi\":{api},\"syncPresets\":{sync},\"presetCount\":{pc},",
            "\"requests\":{{\"total\":{t},\"marge\":{mg},\"orion\":{or},\"registry\":{rg},\"other\":{ot}}},",
            "\"lastSync\":{ls},",
            "\"selfConfig\":{{\"disabled\":{dis},\"gaveUp\":{gu},\"attempts\":{at},\"max\":{mx}}}}}\n"
        ),
        v = json::escape(version),
        up = uptime_secs,
        listen = json::escape(&cfg.listen),
        api = json::escape(&cfg.speaker_api),
        sync = cfg.sync_presets,
        pc = cfg.presets.len(),
        t = stats.get(&stats.total),
        mg = stats.get(&stats.marge),
        or = stats.get(&stats.orion),
        rg = stats.get(&stats.registry),
        ot = stats.get(&stats.other),
        ls = json::escape(&stats.last_sync()),
        dis = sc.disabled,
        gu = sc.gave_up,
        at = sc.attempts,
        mx = sc.max,
    )
}

pub fn html(
    stats: &Stats,
    cfg: &Config,
    sc: &SelfConfigStatus,
    version: &str,
    uptime_secs: u64,
) -> String {
    let (sc_class, sc_label, sc_detail) = selfconfig_summary(sc);
    let last_sync = stats.last_sync();
    let last_sync = if last_sync.is_empty() {
        "—".to_string()
    } else {
        esc(&last_sync)
    };

    let mut rows = String::new();
    if cfg.presets.is_empty() {
        rows.push_str("<tr><td colspan=\"3\" class=\"muted\">no presets configured</td></tr>");
    } else {
        for p in &cfg.presets {
            rows.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td class=\"url\">{}</td></tr>",
                p.slot,
                esc(&p.name),
                esc(&p.url)
            ));
        }
    }

    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="refresh" content="10">
<title>bose-bridge status</title>
<style>
:root{{color-scheme:dark}}
*{{box-sizing:border-box}}
body{{margin:0;min-height:100vh;background:radial-gradient(1200px 800px at 70% -10%,#16202e,#0b0e13);
color:#e6edf3;font:15px/1.5 system-ui,-apple-system,Segoe UI,Roboto,sans-serif;padding:28px}}
.wrap{{max-width:760px;margin:0 auto}}
h1{{font-size:1.4rem;margin:0 0 2px}}
.sub{{color:#8b98a9;margin:0 0 22px;font-size:.85rem}}
a.home{{display:inline-block;color:#8b98a9;text-decoration:none;font-size:.82rem;margin:0 0 14px}}
a.home:hover{{color:#e6edf3}}
.card{{background:#121722;border:1px solid #223049;border-radius:14px;padding:18px 20px;margin:0 0 16px}}
.card h2{{font-size:.8rem;text-transform:uppercase;letter-spacing:.06em;color:#8b98a9;margin:0 0 12px}}
dl{{display:grid;grid-template-columns:auto 1fr;gap:8px 18px;margin:0}}
dt{{color:#8b98a9}}
dd{{margin:0;font-variant-numeric:tabular-nums;word-break:break-word}}
table{{width:100%;border-collapse:collapse;font-variant-numeric:tabular-nums}}
th,td{{text-align:left;padding:6px 8px;border-bottom:1px solid #1c2636}}
th{{color:#8b98a9;font-weight:600;font-size:.8rem}}
.url{{color:#9fd1ff;font-size:.85rem}}
.muted{{color:#5c6b7a}}
.pill{{display:inline-block;padding:2px 10px;border-radius:999px;font-size:.8rem;font-weight:600}}
.ok{{background:#10351f;color:#56d98a}}
.warn{{background:#3a2f12;color:#e8c35a}}
.bad{{background:#3a1619;color:#f2777f}}
.counts{{display:flex;gap:18px;flex-wrap:wrap}}
.counts div{{background:#0e1420;border:1px solid #1c2636;border-radius:10px;padding:10px 14px;min-width:92px}}
.counts b{{display:block;font-size:1.3rem}}
.counts span{{color:#8b98a9;font-size:.78rem}}
pre{{white-space:pre-wrap;color:#f2777f;background:#1a1012;border:1px solid #3a1619;
border-radius:8px;padding:10px;margin:10px 0 0;font-size:.8rem}}
</style></head>
<body><div class="wrap">
<a class="home" href="/">&larr; bose-bridge home</a>
<h1>bose-bridge <span class="muted">v{version}</span></h1>
<p class="sub">on-speaker radio bridge · uptime {uptime} · auto-refreshes every 10&nbsp;s</p>

<div class="card"><h2>Self-configuration</h2>
<dl>
<dt>status</dt><dd><span class="pill {sc_class}">{sc_label}</span></dd>
<dt>attempts</dt><dd>{sc_attempts} / {sc_max}</dd>
<dt>detail</dt><dd>{sc_detail}</dd>
</dl>{failed_block}</div>

<div class="card"><h2>Requests</h2>
<div class="counts">
<div><b>{total}</b><span>total</span></div>
<div><b>{marge}</b><span>marge</span></div>
<div><b>{orion}</b><span>orion (play)</span></div>
<div><b>{registry}</b><span>registry</span></div>
<div><b>{other}</b><span>other</span></div>
</div></div>

<div class="card"><h2>Presets &amp; sync</h2>
<dl>
<dt>sync_presets</dt><dd>{sync}</dd>
<dt>last sync</dt><dd>{last_sync}</dd>
<dt>speaker API</dt><dd>{api}</dd>
<dt>listen</dt><dd>{listen}</dd>
</dl>
<table><thead><tr><th>slot</th><th>name</th><th>url</th></tr></thead>
<tbody>{rows}</tbody></table></div>

<p class="sub">Machine-readable: <code>/status.json</code></p>
</div></body></html>
"#,
        version = esc(version),
        uptime = esc(&fmt_uptime(uptime_secs)),
        sc_class = sc_class,
        sc_label = esc(&sc_label),
        sc_attempts = sc.attempts,
        sc_max = sc.max,
        sc_detail = esc(&sc_detail),
        failed_block = if let Some(note) = &sc.failed_note {
            format!("<pre>{}</pre>", esc(note))
        } else {
            String::new()
        },
        total = stats.get(&stats.total),
        marge = stats.get(&stats.marge),
        orion = stats.get(&stats.orion),
        registry = stats.get(&stats.registry),
        other = stats.get(&stats.other),
        sync = cfg.sync_presets,
        last_sync = last_sync,
        api = esc(&cfg.speaker_api),
        listen = esc(&cfg.listen),
        rows = rows,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, Preset};

    fn sc() -> SelfConfigStatus {
        SelfConfigStatus {
            disabled: false,
            attempts: 0,
            max: 3,
            gave_up: false,
            failed_note: None,
        }
    }

    fn cfg() -> Config {
        Config {
            presets: vec![Preset {
                slot: 1,
                name: "P1 & co".into(),
                url: "https://live1.sr.se/p1-aac-320".into(),
                image: String::new(),
            }],
            ..Config::default()
        }
    }

    #[test]
    fn counts_bucket_by_path() {
        let s = Stats::default();
        s.record("/streaming/support/power_on");
        s.record("/core02/svc-bmx-adapter-orion/prod/orion/abc");
        s.record("/bmx/registry/v1/services");
        s.record("/healthz");
        assert_eq!(s.get(&s.total), 4);
        assert_eq!(s.get(&s.marge), 1);
        assert_eq!(s.get(&s.orion), 1);
        assert_eq!(s.get(&s.registry), 1);
        assert_eq!(s.get(&s.other), 1);
    }

    #[test]
    fn html_escapes_and_shows_sections() {
        let s = Stats::default();
        s.set_last_sync("wrote 2 preset(s)".into());
        let page = html(&s, &cfg(), &sc(), "0.1.0", 3725);
        assert!(page.starts_with("<!doctype html>"));
        assert!(page.contains("bose-bridge"));
        assert!(page.contains("P1 &amp; co")); // escaped
        assert!(page.contains("1h 2m")); // uptime fmt
        assert!(page.contains("wrote 2 preset(s)"));
    }

    #[test]
    fn gave_up_renders_failed_note() {
        let s = Stats::default();
        let bad = SelfConfigStatus {
            disabled: false,
            attempts: 3,
            max: 3,
            gave_up: true,
            failed_note: Some("gave up after 3 attempts".into()),
        };
        let page = html(&s, &cfg(), &bad, "0.1.0", 10);
        assert!(page.contains("GAVE UP"));
        assert!(page.contains("gave up after 3 attempts"));
        assert!(page.contains("class=\"pill bad\""));
    }

    #[test]
    fn json_is_valid_and_has_fields() {
        let s = Stats::default();
        s.record("/streaming/x");
        let body = json(&s, &cfg(), &sc(), "0.1.0", 42);
        assert!(json::parse_object(&body).is_some(), "{body}");
        assert!(body.contains("\"uptimeSeconds\":42"));
        assert!(body.contains("\"presetCount\":1"));
        assert!(body.contains("\"gaveUp\":false"));
    }
}
