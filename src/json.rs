//! Tiny JSON support: escape strings for output, and parse one object whose
//! scalar members we care about (nested values are validated and skipped).

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Str(String),
    Num(f64),
    Bool(bool),
    Null,
    Complex,
}

pub type Object = Vec<(String, Value)>;

pub fn get_str<'a>(obj: &'a Object, key: &str) -> Option<&'a str> {
    obj.iter().find_map(|(k, v)| match v {
        Value::Str(s) if k == key => Some(s.as_str()),
        _ => None,
    })
}

pub fn get_num(obj: &Object, key: &str) -> Option<f64> {
    obj.iter().find_map(|(k, v)| match v {
        Value::Num(n) if k == key => Some(*n),
        _ => None,
    })
}

/// Returns `s` as a quoted JSON string literal.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn parse_object(s: &str) -> Option<Object> {
    let mut p = Parser {
        b: s.as_bytes(),
        i: 0,
    };
    p.ws();
    p.expect(b'{')?;
    let mut out = Vec::new();
    p.ws();
    if p.peek()? == b'}' {
        p.i += 1;
    } else {
        loop {
            p.ws();
            let k = p.string()?;
            p.ws();
            p.expect(b':')?;
            p.ws();
            let v = p.value(0)?;
            out.push((k, v));
            p.ws();
            match p.next()? {
                b',' => continue,
                b'}' => break,
                _ => return None,
            }
        }
    }
    p.ws();
    (p.i == p.b.len()).then_some(out)
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn next(&mut self) -> Option<u8> {
        let c = self.peek()?;
        self.i += 1;
        Some(c)
    }

    fn expect(&mut self, c: u8) -> Option<()> {
        (self.next()? == c).then_some(())
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn value(&mut self, depth: u32) -> Option<Value> {
        if depth > 16 {
            return None;
        }
        match self.peek()? {
            b'"' => Some(Value::Str(self.string()?)),
            b'{' | b'[' => {
                self.skip_complex(depth)?;
                Some(Value::Complex)
            }
            b't' => self.lit("true", Value::Bool(true)),
            b'f' => self.lit("false", Value::Bool(false)),
            b'n' => self.lit("null", Value::Null),
            _ => self.number(),
        }
    }

    fn lit(&mut self, word: &str, v: Value) -> Option<Value> {
        if self.b[self.i..].starts_with(word.as_bytes()) {
            self.i += word.len();
            Some(v)
        } else {
            None
        }
    }

    fn number(&mut self) -> Option<Value> {
        let start = self.i;
        while matches!(
            self.peek(),
            Some(b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
        ) {
            self.i += 1;
        }
        let s = std::str::from_utf8(&self.b[start..self.i]).ok()?;
        s.parse().ok().map(Value::Num)
    }

    fn skip_complex(&mut self, depth: u32) -> Option<()> {
        let open = self.next()?;
        let close = if open == b'{' { b'}' } else { b']' };
        self.ws();
        if self.peek()? == close {
            self.i += 1;
            return Some(());
        }
        loop {
            self.ws();
            if open == b'{' {
                self.string()?;
                self.ws();
                self.expect(b':')?;
                self.ws();
            }
            self.value(depth + 1)?;
            self.ws();
            match self.next()? {
                b',' => continue,
                c if c == close => return Some(()),
                _ => return None,
            }
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let s = self.b.get(self.i..self.i + 4)?;
        self.i += 4;
        u32::from_str_radix(std::str::from_utf8(s).ok()?, 16).ok()
    }

    fn string(&mut self) -> Option<String> {
        self.expect(b'"')?;
        let mut out = String::new();
        loop {
            let start = self.i;
            while let Some(c) = self.peek() {
                if c == b'"' || c == b'\\' || c < 0x20 {
                    break;
                }
                self.i += 1;
            }
            out.push_str(std::str::from_utf8(&self.b[start..self.i]).ok()?);
            match self.next()? {
                b'"' => return Some(out),
                b'\\' => match self.next()? {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{8}'),
                    b'f' => out.push('\u{c}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let hi = self.hex4()?;
                        let cp = if (0xD800..0xDC00).contains(&hi) {
                            if self.next()? != b'\\' || self.next()? != b'u' {
                                return None;
                            }
                            let lo = self.hex4()?;
                            if !(0xDC00..0xE000).contains(&lo) {
                                return None;
                            }
                            0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00)
                        } else {
                            hi
                        };
                        out.push(char::from_u32(cp)?);
                    }
                    _ => return None,
                },
                _ => return None, // raw control character
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_station_payload() {
        let o = parse_object(
            r#" {"streamUrl":"https://x/a.mp3","name":"P4 Å\"x\"","slot":3,"n":null,"x":[1,{"a":[]}],"b":true} "#,
        )
        .unwrap();
        assert_eq!(get_str(&o, "streamUrl"), Some("https://x/a.mp3"));
        assert_eq!(get_str(&o, "name"), Some("P4 Å\"x\""));
        assert_eq!(get_num(&o, "slot"), Some(3.0));
        assert_eq!(get_str(&o, "missing"), None);
    }

    #[test]
    fn surrogate_pairs() {
        let o = parse_object(r#"{"e":"📻"}"#).unwrap();
        assert_eq!(get_str(&o, "e"), Some("📻"));
    }

    #[test]
    fn rejects_invalid() {
        for bad in [
            "",
            "{",
            "[]",
            "{\"a\":}",
            "{\"a\":1,}",
            "{\"a\":1} x",
            "not json",
        ] {
            assert!(parse_object(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn escape_roundtrip() {
        let s = "a\"b\\c\nd\u{1}é";
        let o = parse_object(&format!("{{\"k\":{}}}", escape(s))).unwrap();
        assert_eq!(get_str(&o, "k"), Some(s));
    }
}
