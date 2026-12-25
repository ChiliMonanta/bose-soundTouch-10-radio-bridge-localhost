//! Config file: a deliberately small YAML subset (block style only).
//!
//! ```yaml
//! listen: 0.0.0.0:8181          # bridge address
//! log_level: info               # info | debug
//! speaker_api: 127.0.0.1:8090   # speaker's local web API (for preset sync)
//! sync_presets: true            # write presets to the speaker on start/change
//! presets:
//!   - slot: 1
//!     name: P1
//!     url: https://live1.sr.se/p1-aac-320
//!     image: https://example.com/p1.png   # optional
//! ```
//!
//! Supported: `key: value`, `#` comments, plain / "double" / 'single' quoted
//! scalars, and a block list of maps under `presets`. Not supported: flow
//! style (`{}`/`[]`, except `presets: []`), anchors, multi-line scalars.

use std::fmt;
use std::path::Path;

pub const MAX_SLOT: u8 = 6;

#[derive(Debug, Clone, PartialEq)]
pub struct Preset {
    pub slot: u8,
    pub name: String,
    pub url: String,
    pub image: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub listen: String,
    pub debug: bool,
    pub speaker_api: String,
    pub sync_presets: bool,
    pub presets: Vec<Preset>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            listen: "0.0.0.0:8181".into(),
            debug: false,
            speaker_api: "127.0.0.1:8090".into(),
            sync_presets: true,
            presets: Vec::new(),
        }
    }
}

impl Config {
    pub fn preset(&self, slot: u8) -> Option<&Preset> {
        self.presets.iter().find(|p| p.slot == slot)
    }
}

#[derive(Debug, PartialEq)]
pub struct Error {
    pub line: usize,
    pub msg: String,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line > 0 {
            write!(f, "line {}: {}", self.line, self.msg)
        } else {
            f.write_str(&self.msg)
        }
    }
}

fn err<T>(line: usize, msg: impl Into<String>) -> Result<T, Error> {
    Err(Error {
        line,
        msg: msg.into(),
    })
}

pub fn load(path: &Path) -> Result<Config, Error> {
    let text = std::fs::read_to_string(path).map_err(|e| Error {
        line: 0,
        msg: e.to_string(),
    })?;
    parse(&text)
}

#[derive(Default)]
struct PresetBuilder {
    line: usize,
    key_indent: usize,
    slot: Option<u8>,
    name: Option<String>,
    url: Option<String>,
    image: Option<String>,
}

fn set_once<T>(field: &mut Option<T>, v: T, line: usize, key: &str) -> Result<(), Error> {
    if field.is_some() {
        return err(line, format!("duplicate key '{key}'"));
    }
    *field = Some(v);
    Ok(())
}

pub fn parse(text: &str) -> Result<Config, Error> {
    let mut cfg = Config::default();
    let mut in_presets = false;
    let mut items: Vec<PresetBuilder> = Vec::new();
    let mut seen_top: Vec<&str> = Vec::new();

    for (idx, raw) in text.lines().enumerate() {
        let ln = idx + 1;
        let line = raw.trim_end();
        let content = line.trim_start_matches(' ');
        let indent = line.len() - content.len();
        if content.starts_with('\t') {
            return err(ln, "tabs are not allowed for indentation");
        }
        if content.is_empty() || content.starts_with('#') || content == "---" {
            continue;
        }

        if indent == 0 {
            in_presets = false;
            let (key, val) = split_kv(content, ln)?;
            if seen_top.contains(&key) {
                return err(ln, format!("duplicate key '{key}'"));
            }
            seen_top.push(key);
            match key {
                "listen" => cfg.listen = non_empty(val, ln, key)?,
                "speaker_api" => cfg.speaker_api = non_empty(val, ln, key)?,
                "log_level" => {
                    cfg.debug = match val.to_ascii_lowercase().as_str() {
                        "debug" => true,
                        "info" | "" => false,
                        other => {
                            return err(
                                ln,
                                format!("log_level must be info or debug, got '{other}'"),
                            )
                        }
                    }
                }
                "sync_presets" => cfg.sync_presets = parse_bool(&val, ln)?,
                "presets" => match val.as_str() {
                    "" => in_presets = true,
                    "[]" => {}
                    _ => return err(ln, "presets must be a list of items on the following lines"),
                },
                other => return err(ln, format!("unknown key '{other}'")),
            }
            continue;
        }

        if !in_presets {
            return err(ln, "unexpected indentation");
        }

        let body = if let Some(rest) = content.strip_prefix('-') {
            if !(rest.is_empty() || rest.starts_with(' ')) {
                return err(ln, "expected '- ' to start a preset item");
            }
            let rest_trim = rest.trim_start_matches(' ');
            items.push(PresetBuilder {
                line: ln,
                key_indent: indent + 1 + (rest.len() - rest_trim.len()),
                ..Default::default()
            });
            if rest_trim.is_empty() || rest_trim.starts_with('#') {
                continue;
            }
            rest_trim
        } else {
            match items.last() {
                None => return err(ln, "expected '- ' list item under presets"),
                Some(b) if b.key_indent != indent => {
                    return err(ln, "inconsistent indentation in preset item")
                }
                Some(_) => content,
            }
        };

        let b = items.last_mut().expect("item pushed above");
        let (key, val) = split_kv(body, ln)?;
        match key {
            "slot" => {
                let slot = match val.parse::<u8>() {
                    Ok(s) if (1..=MAX_SLOT).contains(&s) => s,
                    _ => return err(ln, format!("slot must be 1-{MAX_SLOT}, got '{val}'")),
                };
                set_once(&mut b.slot, slot, ln, key)?
            }
            "name" => set_once(&mut b.name, val, ln, key)?,
            "url" => set_once(&mut b.url, val, ln, key)?,
            "image" => set_once(&mut b.image, val, ln, key)?,
            other => return err(ln, format!("unknown preset key '{other}'")),
        }
    }

    for b in items {
        let Some(slot) = b.slot else {
            return err(b.line, "preset is missing 'slot'");
        };
        let url = b.url.unwrap_or_default();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return err(
                b.line,
                format!("preset {slot}: url must start with http:// or https://"),
            );
        }
        if cfg.preset(slot).is_some() {
            return err(b.line, format!("preset slot {slot} defined twice"));
        }
        cfg.presets.push(Preset {
            slot,
            name: b
                .name
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| format!("Preset {slot}")),
            url,
            image: b.image.unwrap_or_default(),
        });
    }
    cfg.presets.sort_by_key(|p| p.slot);
    Ok(cfg)
}

/// Sets (or replaces) one preset in the YAML file, rewriting ONLY the
/// `presets:` block and leaving the rest of the file — keys, comments,
/// blank lines — byte-for-byte as it was. The result is re-parsed before it
/// is written, so a change can never leave an unloadable config on disk.
pub fn update_preset(path: &Path, slot: u8, name: &str, url: &str) -> Result<(), Error> {
    if !(1..=MAX_SLOT).contains(&slot) {
        return err(0, format!("slot must be 1-{MAX_SLOT}"));
    }
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return err(0, "url must start with http:// or https://");
    }
    let text = std::fs::read_to_string(path).map_err(|e| Error {
        line: 0,
        msg: e.to_string(),
    })?;
    let cfg = parse(&text)?; // validate the existing file and read its presets
    let mut presets = cfg.presets;
    presets.retain(|p| p.slot != slot);
    presets.push(Preset {
        slot,
        name: if name.is_empty() {
            format!("Preset {slot}")
        } else {
            name.to_string()
        },
        url: url.to_string(),
        image: String::new(),
    });
    presets.sort_by_key(|p| p.slot);

    let new_text = replace_presets_block(&text, &presets);
    parse(&new_text)?; // never write something we could not load back
    std::fs::write(path, new_text).map_err(|e| Error {
        line: 0,
        msg: e.to_string(),
    })
}

/// Replaces ALL presets in the YAML file with `presets`, rewriting ONLY the
/// `presets:` block (every other line is kept byte-for-byte). Validates each
/// preset, re-parses the result before writing, and writes only if the file
/// content actually changes — so a no-op reconcile touches no flash. Returns
/// whether the file was rewritten. Used by the boot reconcile to mirror the
/// speaker's presets into the config.
pub fn set_presets(path: &Path, presets: &[Preset]) -> Result<bool, Error> {
    for p in presets {
        if !(1..=MAX_SLOT).contains(&p.slot) {
            return err(0, format!("slot must be 1-{MAX_SLOT}"));
        }
        if !(p.url.starts_with("http://") || p.url.starts_with("https://")) {
            return err(0, "url must start with http:// or https://");
        }
    }
    let text = std::fs::read_to_string(path).map_err(|e| Error {
        line: 0,
        msg: e.to_string(),
    })?;
    parse(&text)?; // validate the existing file before touching it
    let mut sorted = presets.to_vec();
    sorted.sort_by_key(|p| p.slot);
    let new_text = replace_presets_block(&text, &sorted);
    if new_text == text {
        return Ok(false); // diff-only: nothing to write
    }
    parse(&new_text)?; // never write something we could not load back
    std::fs::write(path, new_text).map_err(|e| Error {
        line: 0,
        msg: e.to_string(),
    })?;
    Ok(true)
}

/// Serializes a string as a double-quoted YAML scalar, emitting only escapes
/// that `parse_scalar` can read back (`\"`, `\\`, `\n`, `\t`). Any other control
/// character has no escape in this YAML subset, so it is dropped rather than
/// written raw — a raw newline would end the scalar and inject a line. The value
/// therefore always round-trips, and `update_preset` re-parses before writing.
fn yaml_dq(v: &str) -> String {
    let mut o = String::with_capacity(v.len() + 2);
    o.push('"');
    for c in v.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            c if c.is_control() => {} // no supported escape: drop it
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn serialize_presets(presets: &[Preset]) -> String {
    if presets.is_empty() {
        return "presets: []\n".to_string();
    }
    let mut s = String::from("presets:\n");
    for p in presets {
        s.push_str(&format!("  - slot: {}\n", p.slot));
        s.push_str(&format!("    name: {}\n", yaml_dq(&p.name)));
        s.push_str(&format!("    url: {}\n", yaml_dq(&p.url)));
        if !p.image.is_empty() {
            s.push_str(&format!("    image: {}\n", yaml_dq(&p.image)));
        }
    }
    s
}

/// True for a line that starts a new top-level key or comment (ends the
/// `presets:` block): column 0, non-blank.
fn is_top_level(raw: &str) -> bool {
    let line = raw.trim_end();
    let content = line.trim_start_matches(' ');
    let indent = line.len() - content.len();
    indent == 0 && !content.is_empty()
}

fn is_presets_key(raw: &str) -> bool {
    let c = raw.trim_end();
    c.strip_prefix("presets")
        .is_some_and(|r| r.starts_with(':'))
        && (raw.len() - raw.trim_start_matches(' ').len()) == 0
}

/// Replaces the `presets:` block in `text` with a freshly serialized one,
/// keeping every other line unchanged. If there is no `presets:` key, the
/// block is appended.
fn replace_presets_block(text: &str, presets: &[Preset]) -> String {
    let block = serialize_presets(presets);
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.iter().position(|l| is_presets_key(l));

    let Some(s) = start else {
        let mut out = text.to_string();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&block);
        return out;
    };

    // The block runs from `presets:` until the next top-level key/comment.
    let mut e = s + 1;
    while e < lines.len() && !is_top_level(lines[e]) {
        e += 1;
    }
    let mut out = String::new();
    for l in &lines[..s] {
        out.push_str(l);
        out.push('\n');
    }
    out.push_str(&block);
    for l in &lines[e..] {
        out.push_str(l);
        out.push('\n');
    }
    out
}

fn non_empty(v: String, ln: usize, key: &str) -> Result<String, Error> {
    if v.is_empty() {
        return err(ln, format!("'{key}' must not be empty"));
    }
    Ok(v)
}

fn parse_bool(v: &str, ln: usize) -> Result<bool, Error> {
    match v.to_ascii_lowercase().as_str() {
        "true" | "yes" | "on" => Ok(true),
        "false" | "no" | "off" => Ok(false),
        _ => err(ln, format!("expected true or false, got '{v}'")),
    }
}

/// Splits `key: value` (the first `:` followed by space or end of line).
fn split_kv(s: &str, ln: usize) -> Result<(&str, String), Error> {
    let bytes = s.as_bytes();
    let colon = (0..bytes.len())
        .find(|&i| bytes[i] == b':' && matches!(bytes.get(i + 1), None | Some(b' ')));
    let Some(i) = colon else {
        return err(ln, format!("expected 'key: value', got '{s}'"));
    };
    let key = &s[..i];
    if key.is_empty() || !key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
        return err(ln, format!("invalid key '{key}'"));
    }
    Ok((key, parse_scalar(s[i + 1..].trim_start(), ln)?))
}

fn parse_scalar(s: &str, ln: usize) -> Result<String, Error> {
    let mut chars = s.chars();
    match chars.next() {
        None | Some('#') => Ok(String::new()),
        Some(q @ ('"' | '\'')) => {
            let mut out = String::new();
            loop {
                match chars.next() {
                    None => return err(ln, "unterminated quoted string"),
                    Some(c) if c == q => {
                        if q == '\'' && chars.as_str().starts_with('\'') {
                            chars.next();
                            out.push('\'');
                            continue;
                        }
                        break;
                    }
                    Some('\\') if q == '"' => match chars.next() {
                        Some('"') => out.push('"'),
                        Some('\\') => out.push('\\'),
                        Some('n') => out.push('\n'),
                        Some('t') => out.push('\t'),
                        Some('/') => out.push('/'),
                        _ => return err(ln, "unsupported escape in double-quoted string"),
                    },
                    Some(c) => out.push(c),
                }
            }
            let rest = chars.as_str().trim();
            if !(rest.is_empty() || rest.starts_with('#')) {
                return err(ln, "unexpected text after quoted string");
            }
            Ok(out)
        }
        Some(_) => {
            let v = match s.find(" #") {
                Some(i) => &s[..i],
                None => s,
            };
            Ok(v.trim_end().to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
# bridge config
listen: 127.0.0.1:9000   # comment
log_level: debug
sync_presets: no
presets:
  - slot: 2
    name: "P4 Kristianstad"
    url: https://live1.sr.se/p4krist-aac-320
  -   slot: 1
      name: 'Rock''n roll #1'   # quoted hash is kept
      url: http://example.com/a#frag
      image: https://example.com/i.png
  - slot: 3
    url: https://example.com/x
"#;

    #[test]
    fn parses_sample() {
        let c = parse(SAMPLE).unwrap();
        assert_eq!(c.listen, "127.0.0.1:9000");
        assert!(c.debug);
        assert!(!c.sync_presets);
        assert_eq!(c.speaker_api, "127.0.0.1:8090");
        assert_eq!(c.presets.len(), 3);
        assert_eq!(c.presets[0].slot, 1);
        assert_eq!(c.presets[0].name, "Rock'n roll #1");
        assert_eq!(c.presets[0].url, "http://example.com/a#frag");
        assert_eq!(c.presets[0].image, "https://example.com/i.png");
        assert_eq!(c.presets[1].name, "P4 Kristianstad");
        assert_eq!(c.presets[2].name, "Preset 3");
    }

    #[test]
    fn replace_presets_block_keeps_the_rest() {
        let text = "# header comment\nlisten: 0.0.0.0:8181\n# keep me\npresets:\n  - slot: 1\n    name: Old\n    url: https://old/x\nspeaker_api: 127.0.0.1:8090\n";
        let new = [Preset {
            slot: 2,
            name: "New \"One\"".into(),
            url: "https://new/y".into(),
            image: String::new(),
        }];
        let out = replace_presets_block(text, &new);
        // Everything outside the presets block is preserved verbatim.
        assert!(out.contains("# header comment\n"));
        assert!(out.contains("listen: 0.0.0.0:8181\n"));
        assert!(out.contains("# keep me\n"));
        assert!(out.contains("speaker_api: 127.0.0.1:8090\n"));
        // The old preset is gone, the new one is written (name is quoted/escaped).
        assert!(!out.contains("Old"));
        assert!(out.contains("  - slot: 2\n"));
        assert!(out.contains("name: \"New \\\"One\\\"\"\n"));
        // And it still parses, with just the new preset.
        let c = parse(&out).unwrap();
        assert_eq!(c.presets.len(), 1);
        assert_eq!(c.presets[0].slot, 2);
        assert_eq!(c.presets[0].name, "New \"One\"");
        assert_eq!(c.listen, "0.0.0.0:8181");
    }

    #[test]
    fn yaml_dq_escapes_and_round_trips_control_chars() {
        // Newline/tab become supported escapes; a bare control char (CR, NUL) is
        // dropped so it can never break out of the quoted scalar.
        let out = replace_presets_block(
            "",
            &[Preset {
                slot: 1,
                name: "a\nb\tc\rd\u{0}e \"q\" \\z".into(),
                url: "https://x/1".into(),
                image: String::new(),
            }],
        );
        assert!(out.contains(r#"name: "a\nb\tcde \"q\" \\z""#), "{out}");
        // And it parses back to the same string minus the dropped control chars.
        let c = parse(&out).unwrap();
        assert_eq!(c.presets[0].name, "a\nb\tcde \"q\" \\z");
    }

    #[test]
    fn replace_presets_block_appends_when_absent() {
        let out = replace_presets_block(
            "listen: 0.0.0.0:8181\n",
            &[Preset {
                slot: 1,
                name: "P1".into(),
                url: "https://x/1".into(),
                image: String::new(),
            }],
        );
        assert!(out.starts_with("listen: 0.0.0.0:8181\n"));
        assert!(out.contains("presets:\n  - slot: 1\n"));
        assert_eq!(parse(&out).unwrap().presets.len(), 1);
    }

    #[test]
    fn empty_and_defaults() {
        assert_eq!(parse("").unwrap(), Config::default());
        assert_eq!(parse("presets: []\n").unwrap(), Config::default());
    }

    #[test]
    fn repository_example_config_is_valid() {
        let c = parse(include_str!("../config/bose-bridge.yaml")).unwrap();
        assert_eq!(c.presets.len(), 6);
    }

    fn err_line(s: &str) -> usize {
        parse(s).unwrap_err().line
    }

    #[test]
    fn reports_errors_with_lines() {
        assert_eq!(err_line("listen: x\nbogus: 1\n"), 2);
        assert_eq!(err_line("presets:\n  - slot: 7\n    url: http://x\n"), 2);
        assert_eq!(err_line("presets:\n  - slot: 1\n    url: ftp://x\n"), 2);
        assert_eq!(err_line("presets:\n  - slot: 1\n      url: http://x\n"), 3);
        assert_eq!(
            err_line("presets:\n  - slot: 1\n    url: http://x\n  - slot: 1\n    url: http://y\n"),
            4
        );
        assert_eq!(err_line("presets:\n  - name: x\n    url: http://x\n"), 2);
        assert_eq!(err_line("presets:\n  - slot: 1\n    slot: 2\n"), 3);
        assert_eq!(err_line("  listen: x\n"), 1);
        assert_eq!(err_line("listen: \"abc\n"), 1);
        assert_eq!(err_line("sync_presets: maybe\n"), 1);
        assert_eq!(err_line("listen: a\nlisten: b\n"), 2);
        assert_eq!(err_line("presets:\n\t- slot: 1\n"), 2);
    }
}
