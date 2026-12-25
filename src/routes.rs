//! Bose cloud endpoint emulation (marge / bmx / orion).
//!
//! Route behavior mirrors the Go bridge from bose-soundTouch-10-radio-bridge,
//! plus preset lookup by slot from the config file.

use crate::config::{Config, Preset};
use crate::http::{Request, Response};
use crate::{b64, json, timefmt};

pub const DEFAULT_STATION_NAME: &str = "Internet Radio";
const BOSE_XML: &str = "application/vnd.bose.streaming-v1.2+xml";
const XML_DECL: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
const ORION_BASES: &[&str] = &[
    "/core02/svc-bmx-adapter-orion/prod/orion",
    "/svc-bmx-adapter-orion/prod/orion",
    "/orion",
];
// Mode B (<device> served in /full so the physical preset buttons work): the
// speaker recalls presets from its marge ACCOUNT, and it syncs that list from
// /full on every boot. Listing the device (by its own id) with the presets
// below makes it keep the account across reboots and load these presets.
// SoundTouch 10 (rhino) identity the speaker reported; a complete element is
// safest, but the speaker only needs to find its own deviceid.
const DEVICE_PRODUCT: &str = "SoundTouch 10 sm2";
const DEVICE_FIRMWARE: &str = "26.0.1.46256.3990103 epdbuild.trunk.hepdswbld04.2020-08-02T22:43:32";
// soundcork DEFAULT_DATESTR: the ONLY preset-timestamp format proven not to
// crash the speaker's parser. RFC3339 'Z' timestamps INSIDE presets reboot it
// (~60 s after /full), so every timestamp in a <preset> must use this exactly.
const PRESET_DATE: &str = "2012-09-19T12:43:00.000+00:00";

#[derive(Debug, PartialEq)]
pub struct Station {
    pub name: String,
    pub stream_url: String,
    pub image_url: String,
}

pub fn handle(req: &Request, cfg: &Config) -> Response {
    let path = collapse_slashes(&req.path);
    let p = path.as_str();

    if p == "/healthz" {
        return Response::text(200, "ok");
    }
    if p == "/" {
        return get_only(req, || registry(req, cfg));
    }

    for prefix in ["/marge/streaming", "/streaming"] {
        let Some(rest) = p.strip_prefix(prefix) else {
            continue;
        };
        match rest {
            "/support/power_on" => {
                info!("power_on from speaker");
                return if req.method == "POST" {
                    Response::json(200, "{}\n")
                } else {
                    method_not_allowed()
                };
            }
            "/sourceproviders" => return get_only(req, || bose_xml(source_providers_xml())),
            _ => {}
        }
        if rest.starts_with("/account/") {
            if is_account_device_path(p) {
                return account_device(req, p);
            }
            return account(req, p, cfg);
        }
        if rest.starts_with("/device/") {
            if !p.ends_with("/streaming_token") {
                return not_found();
            }
            return get_only(req, || {
                Response::new(200)
                    .header("Authorization", "c3dvcmRmaXNoCg==")
                    .header("ETag", timefmt::now_millis().to_string())
            });
        }
    }

    if p == "/bmx/registry/v1/services" || p == "/registry/v1/services" {
        return get_only(req, || registry(req, cfg));
    }

    for base in ORION_BASES {
        if let Some(rest) = p.strip_prefix(base) {
            if rest.starts_with('/') {
                return get_only(req, || orion(req, rest, cfg));
            }
        }
    }

    debug!("unmatched {} {}", req.method, p);
    match req.method.as_str() {
        "GET" | "POST" | "PUT" | "DELETE" => Response::json(200, "{}\n"),
        _ => Response::new(200),
    }
}

fn collapse_slashes(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 1);
    for c in path.chars() {
        if !(c == '/' && out.ends_with('/')) {
            out.push(c);
        }
    }
    if !out.starts_with('/') {
        out.insert(0, '/');
    }
    out
}

fn get_only(req: &Request, f: impl FnOnce() -> Response) -> Response {
    if req.method == "GET" {
        f()
    } else {
        method_not_allowed()
    }
}

fn method_not_allowed() -> Response {
    Response::text(405, "method not allowed\n")
}

fn not_found() -> Response {
    Response::text(404, "404 page not found\n")
}

fn bose_xml(body: String) -> Response {
    bose_xml_status(200, body)
}

fn bose_xml_status(status: u16, body: String) -> Response {
    Response::new(status)
        .header("Content-Type", BOSE_XML)
        .header("ETag", timefmt::now_millis().to_string())
        .body(body)
}

/// Matches `/account/{id}/device[/...]`, which the speaker calls while pairing
/// (`setMargeAccount`) and, with an account set, when storing presets/recents.
fn is_account_device_path(p: &str) -> bool {
    let parts: Vec<&str> = p.trim_matches('/').split('/').collect();
    parts
        .windows(3)
        .any(|w| w[0] == "account" && w[2] == "device")
}

fn device_id_from_path(p: &str) -> String {
    let parts: Vec<&str> = p.trim_matches('/').split('/').collect();
    parts
        .iter()
        .position(|s| *s == "device")
        .and_then(|i| parts.get(i + 1))
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_default()
}

fn xml_attr(s: &str, name: &str) -> Option<String> {
    let pat = format!("{name}=\"");
    let i = s.find(&pat)? + pat.len();
    let e = s[i..].find('"')?;
    Some(s[i..i + e].to_string())
}

fn xml_elem(s: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let i = s.find(&open)? + open.len();
    let e = s[i..].find(&close)?;
    Some(s[i..i + e].to_string())
}

fn account_device_xml(device_id: &str, ipaddress: &str, name: &str) -> String {
    let now = now();
    format!(
        "{XML_DECL}<device deviceid=\"{}\"><createdOn>{now}</createdOn><ipaddress>{}</ipaddress><name>{}</name><updatedOn>{now}</updatedOn></device>",
        xml_escape(device_id),
        xml_escape(ipaddress),
        xml_escape(name),
    )
}

/// Acknowledges device pairing/removal so the speaker accepts the account and
/// stores `margeAccountUUID`. The `deviceid` is echoed from what the speaker
/// sent (body attribute, else the path) — nothing device-specific is baked in.
/// Mirrors the Go bridge: a 404 here fails pairing with 1038.
fn account_device(req: &Request, p: &str) -> Response {
    match req.method.as_str() {
        "POST" | "PUT" => {
            let body = String::from_utf8_lossy(&req.body);
            let device_id = xml_attr(&body, "deviceid")
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| device_id_from_path(p));
            let name = xml_elem(&body, "name").unwrap_or_default();
            let ip = xml_elem(&body, "ipaddress").unwrap_or_default();
            info!("device {} for {} {}", device_id, req.method, p);
            let status = if req.method == "POST" { 201 } else { 200 };
            bose_xml_status(status, account_device_xml(&device_id, &ip, &name))
        }
        "DELETE" => Response::new(200),
        "GET" => {
            if p.contains("/group") {
                bose_xml(format!("{XML_DECL}<groups/>"))
            } else {
                bose_xml(account_device_xml(&device_id_from_path(p), "", ""))
            }
        }
        _ => method_not_allowed(),
    }
}

fn account(req: &Request, p: &str, cfg: &Config) -> Response {
    let suffix = ["/sources", "/provider_settings", "/full"]
        .into_iter()
        .find(|s| p.ends_with(s));
    let Some(suffix) = suffix else {
        return not_found();
    };
    get_only(req, || {
        let id = xml_escape(&parse_account_id(p, suffix));
        bose_xml(match suffix {
            "/sources" => account_sources_xml(),
            "/provider_settings" => provider_settings_xml(&id),
            _ => {
                info!("account/full for account {id}");
                account_full_xml(&id, cfg)
            }
        })
    })
}

pub fn parse_account_id(path: &str, suffix: &str) -> String {
    let trimmed = path.strip_suffix(suffix).unwrap_or(path).trim_matches('/');
    let parts: Vec<&str> = trimmed.split('/').collect();
    if let Some(i) = parts.iter().position(|s| *s == "account") {
        return match parts.get(i + 1) {
            Some(id) if !id.is_empty() => id.to_string(),
            _ => "unknown".into(),
        };
    }
    match parts.last() {
        Some(last) if !last.is_empty() => last.to_string(),
        _ => "unknown".into(),
    }
}

fn registry(req: &Request, cfg: &Config) -> Response {
    let scheme = req
        .header("x-forwarded-proto")
        .filter(|s| !s.is_empty())
        .unwrap_or("http");
    let host = match req.header("host").filter(|h| !h.is_empty()) {
        Some(h) => h.to_string(),
        None => cfg.listen.replace("0.0.0.0", "127.0.0.1"),
    };
    let origin = format!("{scheme}://{host}");
    let orion_base = json::escape(&format!("{origin}/core02/svc-bmx-adapter-orion/prod/orion"));
    let orion_station = json::escape(&format!("{origin}/orion/station"));
    Response::json(
        200,
        format!(
            concat!(
                r#"{{"_links":{{"bmx_services_availability":{{"href":"../servicesAvailability"}}}},"#,
                r#""askAgainAfter":1230482,"bmx_services":[{{"_links":{{"bmx_token":{{"href":"/token"}},"self":{{"href":"/"}}}},"#,
                r##""askAdapter":false,"assets":{{"color":"#000000","description":"Custom radio stations with BMX.","name":"Custom Stations"}},"##,
                r#""authenticationModel":{{"anonymousAccount":{{"autoCreate":true,"enabled":true}}}},"#,
                r#""baseUrl":{},"id":{{"name":"LOCAL_INTERNET_RADIO","value":11}},"streamTypes":["liveRadio"]}}],"#,
                r#""services":{{"orion":{}}}}}"#,
                "\n"
            ),
            orion_base, orion_station
        ),
    )
}

fn orion(req: &Request, rest: &str, cfg: &Config) -> Response {
    let token = match req.query_param("data").filter(|d| !d.trim().is_empty()) {
        Some(d) => d.trim().to_string(),
        None => {
            let t = rest.trim_start_matches('/');
            t.strip_prefix("station/")
                .unwrap_or(t)
                .trim_matches('/')
                .to_string()
        }
    };
    if token.is_empty() || token == "station" {
        return Response::text(400, "missing data parameter\n");
    }
    match resolve_station(&token, cfg) {
        Ok(st) => {
            info!("play '{}' -> {}", st.name, st.stream_url);
            Response::json(200, orion_json(&st))
        }
        Err(e) => {
            warn!("orion: invalid data: {e}");
            Response::text(400, &format!("invalid data: {e}\n"))
        }
    }
}

fn from_preset(p: &Preset) -> Station {
    Station {
        name: p.name.clone(),
        stream_url: p.url.clone(),
        image_url: p.image.clone(),
    }
}

/// Decodes a preset location. A `slot` member is looked up in the config
/// (so stations can change without rewriting presets); otherwise the
/// embedded `streamUrl` is used (legacy format from the Go bridge).
pub fn resolve_station(token: &str, cfg: &Config) -> Result<Station, String> {
    let bytes = b64::decode(token).ok_or("invalid base64url")?;
    let text = String::from_utf8(bytes).map_err(|_| "payload is not utf-8")?;
    let obj = json::parse_object(&text).ok_or("payload is not a JSON object")?;

    if let Some(slot) = json::get_num(&obj, "slot") {
        if slot.fract() == 0.0 && (1.0..=255.0).contains(&slot) {
            if let Some(p) = cfg.preset(slot as u8) {
                return Ok(from_preset(p));
            }
        }
    }

    let stream_url = json::get_str(&obj, "streamUrl")
        .filter(|s| !s.is_empty())
        .ok_or("streamUrl is required")?;
    Ok(Station {
        name: json::get_str(&obj, "name")
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_STATION_NAME)
            .to_string(),
        stream_url: stream_url.to_string(),
        image_url: json::get_str(&obj, "imageUrl").unwrap_or("").to_string(),
    })
}

fn orion_json(st: &Station) -> String {
    let url = json::escape(&st.stream_url);
    format!(
        concat!(
            r#"{{"audio":{{"hasPlaylist":true,"isRealtime":true,"maxTimeout":60,"streamUrl":{url},"#,
            r#""streams":[{{"hasPlaylist":true,"isRealtime":true,"bufferingTimeout":20,"connectingTimeout":10,"maxTimeout":60,"streamUrl":{url}}}]}},"#,
            r#""imageUrl":{img},"isFavorite":false,"name":{name},"streamType":"liveRadio"}}"#,
            "\n"
        ),
        url = url,
        img = json::escape(&st.image_url),
        name = json::escape(&st.name),
    )
}

pub fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

fn now() -> String {
    timefmt::rfc3339(timefmt::now_secs())
}

fn source_xml(now: &str) -> String {
    format!(
        r#"<source id="11" type="Audio"><createdOn>{now}</createdOn><credential type="token"></credential><name></name><sourceproviderid>11</sourceproviderid><sourcename>Custom Stations</sourcename><sourceSettings></sourceSettings><updatedOn>{now}</updatedOn><username></username></source>"#
    )
}

fn provider_setting_xml(id: &str) -> String {
    format!(
        "<providerSetting><boseId>{id}</boseId><keyName>ELIGIBLE_FOR_TRIAL</keyName><value>true</value><providerId>14</providerId></providerSetting>"
    )
}

fn source_providers_xml() -> String {
    let n = now();
    format!(
        "{XML_DECL}<sourceProviders><sourceprovider id=\"11\"><createdOn>{n}</createdOn><name>LOCAL_INTERNET_RADIO</name><updatedOn>{n}</updatedOn></sourceprovider></sourceProviders>"
    )
}

fn provider_settings_xml(id: &str) -> String {
    format!(
        "{XML_DECL}<providerSettings>{}</providerSettings>",
        provider_setting_xml(id)
    )
}

fn account_full_xml(id: &str, cfg: &Config) -> String {
    // Mode B when the account id is the speaker's own device id: list the device
    // with its presets so the buttons work and the account persists. Otherwise
    // Mode A: empty <devices>, the speaker drops the account but keeps the
    // source and uses local presets.
    let devices = if is_device_id(id) {
        device_xml(id, cfg)
    } else {
        String::new()
    };
    format!(
        "{XML_DECL}<account id=\"{id}\"><accountStatus>OK</accountStatus><devices>{devices}</devices><mode>global</mode><preferredLanguage>en</preferredLanguage><providerSettings>{}</providerSettings><sources>{}</sources></account>",
        provider_setting_xml(id),
        source_xml(&now())
    )
}

/// True for a 12-hex-digit SoundTouch device id (e.g. `AABBCCDDEEFF`), which is
/// how a Mode B pairing names the account so `/full` can list that device.
fn is_device_id(id: &str) -> bool {
    id.len() == 12 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn device_xml(device_id: &str, cfg: &Config) -> String {
    let n = now();
    format!(
        concat!(
            "<device deviceid=\"{id}\">",
            "<attachedProduct product_code=\"{prod}\"><components></components>",
            "<productlabel>{prod}</productlabel><serialnumber></serialnumber></attachedProduct>",
            "<createdOn>{n}</createdOn><firmwareVersion>{fw}</firmwareVersion><ipaddress></ipaddress>",
            "<name>SoundTouch 10</name><presets>{presets}</presets><recents></recents>",
            "<serialnumber></serialnumber><updatedOn>{n}</updatedOn></device>"
        ),
        id = device_id,
        prod = DEVICE_PRODUCT,
        n = n,
        fw = DEVICE_FIRMWARE,
        presets = cfg.presets.iter().map(preset_full_xml).collect::<String>(),
    )
}

/// One `<preset>` in the exact soundcork layout (section 6.5 of the findings):
/// the only format the speaker accepts without rebooting. Timestamps MUST be
/// `PRESET_DATE`. `location` is the same base64url payload used for playback, so
/// the orion resolve a button triggers matches what was stored.
fn preset_full_xml(p: &Preset) -> String {
    let name = xml_escape(&p.name);
    let loc = crate::speaker::preset_location(p);
    format!(
        concat!(
            "<preset buttonNumber=\"{btn}\"><containerArt></containerArt>",
            "<contentItemType>stationurl</contentItemType><createdOn>{d}</createdOn>",
            "<location>{loc}</location><name>{name}</name><username>{name}</username>",
            "<source id=\"11\" type=\"Audio\"><createdOn>{d}</createdOn>",
            "<credential type=\"token\"></credential><name></name><sourceproviderid>11</sourceproviderid>",
            "<sourcename>Custom Stations</sourcename><sourceSettings></sourceSettings>",
            "<updatedOn>{d}</updatedOn><username></username></source><updatedOn>{d}</updatedOn></preset>"
        ),
        btn = p.slot,
        d = PRESET_DATE,
        loc = loc,
        name = name,
    )
}

fn account_sources_xml() -> String {
    format!("{XML_DECL}<sources>{}</sources>", source_xml(&now()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Preset;

    fn cfg() -> Config {
        Config {
            presets: vec![Preset {
                slot: 2,
                name: "From Config".into(),
                url: "https://cfg.example/live".into(),
                image: String::new(),
            }],
            ..Config::default()
        }
    }

    fn get(target: &str) -> Response {
        handle(
            &Request::for_test("GET", target, &[("Host", "bridge:8181")]),
            &cfg(),
        )
    }

    fn enc(json: &str) -> String {
        b64::encode_url(json.as_bytes())
    }

    #[test]
    fn healthz() {
        let r = get("/healthz");
        assert_eq!((r.status, r.body_str()), (200, "ok"));
        assert_eq!(get("//healthz").body_str(), "ok");
    }

    #[test]
    fn registry_uses_host_and_forwarded_proto() {
        let r = handle(
            &Request::for_test(
                "GET",
                "/bmx/registry/v1/services",
                &[("Host", "example.com"), ("X-Forwarded-Proto", "https")],
            ),
            &cfg(),
        );
        assert_eq!(r.status, 200);
        let b = r.body_str();
        assert!(b.contains(r#""orion":"https://example.com/orion/station""#));
        assert!(b.contains(
            r#""baseUrl":"https://example.com/core02/svc-bmx-adapter-orion/prod/orion""#
        ));
        assert!(b.contains("LOCAL_INTERNET_RADIO"));
        assert_eq!(get("/").status, 200);
        assert_eq!(get("/registry/v1/services").status, 200);
    }

    #[test]
    fn registry_json_is_valid() {
        let body = get("/bmx/registry/v1/services").body_str().to_string();
        assert!(json::parse_object(&body).is_some(), "{body}");
    }

    #[test]
    fn orion_legacy_query_and_path() {
        let data = enc(r#"{"streamUrl":"https://live1.sr.se/p4sth-aac-320","name":"P4"}"#);
        let r = get(&format!("/orion/station?data={data}"));
        assert_eq!(r.status, 200);
        assert!(r.body_str().contains("p4sth-aac-320"));
        assert!(json::parse_object(r.body_str()).is_some());

        let data = enc(r#"{"streamUrl":"https://x/live.mp3"}"#);
        for base in ORION_BASES {
            let r = get(&format!("{base}/{data}"));
            assert_eq!(r.status, 200, "{base}");
            assert!(r.body_str().contains("live.mp3"));
            assert!(r.body_str().contains(DEFAULT_STATION_NAME));
        }
    }

    #[test]
    fn orion_slot_lookup_prefers_config() {
        let data = enc(r#"{"slot":2,"name":"Old","streamUrl":"https://old/x"}"#);
        let r = get(&format!("/core02/svc-bmx-adapter-orion/prod/orion/{data}"));
        assert!(r.body_str().contains("https://cfg.example/live"));
        assert!(r.body_str().contains("From Config"));
        // Unknown slot falls back to embedded URL.
        let data = enc(r#"{"slot":5,"streamUrl":"https://old/x"}"#);
        assert!(get(&format!("/orion/{data}"))
            .body_str()
            .contains("https://old/x"));
    }

    #[test]
    fn orion_errors() {
        assert_eq!(get("/orion/station").status, 400);
        assert_eq!(get("/orion/").status, 400);
        assert_eq!(get("/orion/station?data=!!!").status, 400);
        assert_eq!(
            get(&format!("/orion/{}", enc(r#"{"name":"x"}"#))).status,
            400
        );
        assert_eq!(get(&format!("/orion/{}", enc(r#"{"slot":9}"#))).status, 400);
    }

    #[test]
    fn power_on() {
        let post = Request::for_test("POST", "/marge/streaming/support/power_on", &[]);
        assert_eq!(handle(&post, &cfg()).body_str(), "{}\n");
        assert_eq!(get("/marge/streaming/support/power_on").status, 405);
        assert_eq!(get("/streaming/support/power_on").status, 405);
    }

    #[test]
    fn streaming_token() {
        let r = get("/streaming/device/abc/streaming_token");
        assert_eq!(r.status, 200);
        assert_eq!(r.get_header("Authorization"), Some("c3dvcmRmaXNoCg=="));
        assert!(r.get_header("ETag").is_some());
        assert_eq!(get("/streaming/device/abc/not_token").status, 404);
    }

    #[test]
    fn account_endpoints() {
        let r = get("/marge/streaming/account/abc123/full");
        assert_eq!(r.get_header("Content-Type"), Some(BOSE_XML));
        assert!(r.body_str().contains(r#"<account id="abc123">"#));
        assert!(get("/marge/streaming/account/abc/sources")
            .body_str()
            .contains("<sources><source id=\"11\""));
        assert!(get("/streaming/account/abc/provider_settings")
            .body_str()
            .contains("<boseId>abc</boseId>"));
        assert_eq!(get("/marge/streaming/account/abc/other").status, 404);
        assert!(get("/marge/streaming/account/<x>/full")
            .body_str()
            .contains("&lt;x&gt;"));
        assert!(get("/marge/streaming/sourceproviders")
            .body_str()
            .contains("LOCAL_INTERNET_RADIO"));
    }

    #[test]
    fn full_mode_a_vs_mode_b() {
        // Non-device account id -> Mode A: empty <devices>, no presets.
        let ra = get("/streaming/account/1234567/full");
        let a = ra.body_str();
        assert!(a.contains("<devices></devices>"), "{a}");
        assert!(!a.contains("<preset "), "{a}");
        // 12-hex device id -> Mode B: the device is listed with its presets, in
        // the soundcork layout (buttonNumber + the DEFAULT_DATESTR timestamp).
        let rb = get("/streaming/account/AABBCCDDEEFF/full");
        let b = rb.body_str();
        assert!(b.contains(r#"<device deviceid="AABBCCDDEEFF">"#), "{b}");
        assert!(b.contains(r#"<preset buttonNumber="2">"#), "{b}");
        assert!(b.contains("From Config"), "{b}");
        assert!(b.contains("2012-09-19T12:43:00.000+00:00"), "{b}");
        // Must NOT leak an RFC3339 'Z' timestamp inside a <preset> (reboots it).
        // ('Z' can appear in the base64url <location>, so check the tags only.)
        let preset = &b[b.find("<preset ").unwrap()..b.find("</preset>").unwrap()];
        assert!(
            !preset.contains("Z</createdOn>") && !preset.contains("Z</updatedOn>"),
            "RFC3339-Z timestamp inside preset: {preset}"
        );
    }

    fn req_body(method: &str, target: &str, body: &str) -> Request {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        Request {
            method: method.into(),
            path: path.into(),
            query: query.into(),
            headers: vec![("Host".into(), "bridge:8181".into())],
            body: body.as_bytes().to_vec(),
            keep_alive: false,
        }
    }

    #[test]
    fn pairing_device_endpoints() {
        let cfg = cfg();

        // 6.2: POST .../device/ must be 201 and echo the deviceid the speaker
        // sent in the body (nothing baked in), or pairing fails with 1038.
        let body = r#"<?xml version="1.0" encoding="UTF-8" ?><device deviceid="A0B1C2D3E4F5"><name>SoundTouch 10</name><macaddress>A0B1C2D3E4F5</macaddress></device>"#;
        let r = handle(
            &req_body("POST", "/marge/streaming/account/1234567/device/", body),
            &cfg,
        );
        assert_eq!(r.status, 201);
        assert_eq!(r.get_header("Content-Type"), Some(BOSE_XML));
        assert!(r.body_str().contains(r#"<device deviceid="A0B1C2D3E4F5">"#));
        assert!(r.body_str().contains("<name>SoundTouch 10</name>"));

        // Also served without the /marge prefix (normalized margeServerUrl).
        assert_eq!(
            handle(
                &req_body("POST", "/streaming/account/1234567/device/", body),
                &cfg,
            )
            .status,
            201
        );

        // 6.6: group query -> 200 <groups/> (seen in pairing and in boot).
        let g = get("/streaming/account/1234567/device/A0B1C2D3E4F5/group/");
        assert_eq!(g.status, 200);
        assert!(g.body_str().contains("<groups/>"));

        // DELETE .../device/{id} -> 200.
        assert_eq!(
            handle(
                &req_body("DELETE", "/streaming/account/1/device/ABC", ""),
                &cfg
            )
            .status,
            200
        );

        // 6.7/6.8: PUT preset and POST recent go through the same handler.
        assert_eq!(
            handle(
                &req_body("PUT", "/streaming/account/1/device/ABC/preset/1", ""),
                &cfg,
            )
            .status,
            200
        );
        assert_eq!(
            handle(
                &req_body("POST", "/streaming/account/1/device/ABC/recent", ""),
                &cfg,
            )
            .status,
            201
        );

        // deviceid falls back to the path when the body carries none.
        let r = handle(
            &req_body("PUT", "/streaming/account/1/device/FEEDFACE/preset/2", ""),
            &cfg,
        );
        assert!(r.body_str().contains(r#"<device deviceid="FEEDFACE">"#));

        // A non-device account path is still 404 (not swallowed by the above).
        assert_eq!(get("/marge/streaming/account/abc/other").status, 404);
    }

    #[test]
    fn account_id_parsing() {
        assert_eq!(
            parse_account_id("/marge/streaming/account/abc/full", "/full"),
            "abc"
        );
        assert_eq!(
            parse_account_id("/marge/streaming/account//full", "/full"),
            "unknown"
        );
        assert_eq!(parse_account_id("/", "/full"), "unknown");
    }

    #[test]
    fn catch_all() {
        let r = get("/something/else");
        assert_eq!((r.status, r.body_str()), (200, "{}\n"));
        let h = handle(&Request::for_test("HEAD", "/x", &[]), &cfg());
        assert_eq!((h.status, h.body.len()), (200, 0));
    }
}
