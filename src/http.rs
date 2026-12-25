//! Minimal HTTP/1.1 server-side request parsing and response writing.

use std::io::{self, Read, Write};

const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
    #[allow(dead_code)]
    pub body: Vec<u8>,
    pub keep_alive: bool,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Returns the (percent-decoded) value of query parameter `key`.
    pub fn query_param(&self, key: &str) -> Option<String> {
        self.query.split('&').find_map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            (percent_decode(k) == key).then(|| percent_decode(v))
        })
    }

    #[cfg(test)]
    pub fn for_test(method: &str, target: &str, headers: &[(&str, &str)]) -> Request {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        Request {
            method: method.into(),
            path: path.into(),
            query: query.into(),
            headers: headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            body: Vec::new(),
            keep_alive: false,
        }
    }
}

/// Percent-decoding; `+` is kept as-is (base64 payloads may contain it).
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn new(status: u16) -> Response {
        Response {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    pub fn header(mut self, k: &str, v: impl Into<String>) -> Response {
        self.headers.push((k.to_string(), v.into()));
        self
    }

    pub fn body(mut self, body: impl Into<Vec<u8>>) -> Response {
        self.body = body.into();
        self
    }

    pub fn json(status: u16, body: impl Into<Vec<u8>>) -> Response {
        Response::new(status)
            .header("Content-Type", "application/json")
            .body(body)
    }

    pub fn text(status: u16, body: &str) -> Response {
        Response::new(status)
            .header("Content-Type", "text/plain; charset=utf-8")
            .body(body)
    }

    #[cfg(test)]
    pub fn get_header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    #[cfg(test)]
    pub fn body_str(&self) -> &str {
        std::str::from_utf8(&self.body).unwrap()
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        _ => "Internal Server Error",
    }
}

fn invalid(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// One client connection; keeps a read buffer across keep-alive requests.
pub struct Conn<S> {
    pub stream: S,
    buf: Vec<u8>,
}

impl<S: Read + Write> Conn<S> {
    pub fn new(stream: S) -> Self {
        Conn {
            stream,
            buf: Vec::new(),
        }
    }

    fn fill(&mut self) -> io::Result<usize> {
        let mut tmp = [0u8; 2048];
        let n = self.stream.read(&mut tmp)?;
        self.buf.extend_from_slice(&tmp[..n]);
        Ok(n)
    }

    /// Reads the next request. `Ok(None)` means the peer closed cleanly.
    pub fn read_request(&mut self) -> io::Result<Option<Request>> {
        let (head_len, sep_len) = loop {
            let crlf = find(&self.buf, b"\r\n\r\n").map(|p| (p, 4));
            let lf = find(&self.buf, b"\n\n").map(|p| (p, 2));
            if let Some(found) = match (crlf, lf) {
                (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
                (a, b) => a.or(b),
            } {
                break found;
            }
            if self.buf.len() > MAX_HEAD {
                return Err(invalid("request head too large"));
            }
            if self.fill()? == 0 {
                return if self.buf.iter().all(|c| c.is_ascii_whitespace()) {
                    Ok(None)
                } else {
                    Err(invalid("connection closed mid-request"))
                };
            }
        };

        let head = std::str::from_utf8(&self.buf[..head_len])
            .map_err(|_| invalid("request head is not utf-8"))?
            .trim_start_matches(['\r', '\n']);
        let mut lines = head.lines();
        let request_line = lines.next().ok_or_else(|| invalid("empty request"))?;
        let mut parts = request_line.split_whitespace();
        let (Some(method), Some(target), version) = (parts.next(), parts.next(), parts.next())
        else {
            return Err(invalid("malformed request line"));
        };
        let version = version.unwrap_or("HTTP/1.0");

        let mut headers = Vec::new();
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                headers.push((k.trim().to_string(), v.trim().to_string()));
            }
        }

        // Absolute-form target: http://host/path?query
        let target = match target.find("://") {
            Some(i) => match target[i + 3..].find('/') {
                Some(j) => &target[i + 3 + j..],
                None => "/",
            },
            None => target,
        };
        let (path, query) = target.split_once('?').unwrap_or((target, ""));

        let mut req = Request {
            method: method.to_ascii_uppercase(),
            path: path.to_string(),
            query: query.to_string(),
            headers,
            body: Vec::new(),
            keep_alive: false,
        };
        let conn_hdr = req.header("connection").unwrap_or("").to_ascii_lowercase();
        let chunked = req
            .header("transfer-encoding")
            .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
        req.keep_alive = version == "HTTP/1.1" && !conn_hdr.contains("close") && !chunked;

        let content_length: usize = match req.header("content-length") {
            Some(v) => v.parse().map_err(|_| invalid("bad content-length"))?,
            None => 0,
        };
        if content_length > MAX_BODY {
            return Err(invalid("request body too large"));
        }
        self.buf.drain(..head_len + sep_len);
        while self.buf.len() < content_length {
            if self.fill()? == 0 {
                return Err(invalid("connection closed mid-body"));
            }
        }
        req.body = self.buf.drain(..content_length).collect();
        if chunked {
            // Unsupported; the connection is closed after the response.
            self.buf.clear();
        }
        Ok(Some(req))
    }

    pub fn write_response(
        &mut self,
        resp: &Response,
        head_only: bool,
        keep_alive: bool,
    ) -> io::Result<()> {
        let mut out = Vec::with_capacity(256 + resp.body.len());
        out.extend_from_slice(
            format!("HTTP/1.1 {} {}\r\n", resp.status, reason(resp.status)).as_bytes(),
        );
        for (k, v) in &resp.headers {
            out.extend_from_slice(format!("{k}: {v}\r\n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "Content-Length: {}\r\nConnection: {}\r\n\r\n",
                resp.body.len(),
                if keep_alive { "keep-alive" } else { "close" }
            )
            .as_bytes(),
        );
        if !head_only {
            out.extend_from_slice(&resp.body);
        }
        self.stream.write_all(&out)?;
        self.stream.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    struct Duplex {
        input: Cursor<Vec<u8>>,
        output: Vec<u8>,
    }
    impl Read for Duplex {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            // Return at most 7 bytes per read to exercise buffering.
            let n = b.len().min(7);
            self.input.read(&mut b[..n])
        }
    }
    impl Write for Duplex {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.output.write(b)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn conn(raw: &str) -> Conn<Duplex> {
        Conn::new(Duplex {
            input: Cursor::new(raw.as_bytes().to_vec()),
            output: Vec::new(),
        })
    }

    #[test]
    fn parses_pipelined_requests_with_body() {
        let mut c = conn(
            "POST /marge/streaming/support/power_on HTTP/1.1\r\nHost: h:1\r\nContent-Length: 5\r\n\r\nhelloGET /a?data=x%2Dy&z HTTP/1.1\r\nhost: h\r\nConnection: close\r\n\r\n",
        );
        let r1 = c.read_request().unwrap().unwrap();
        assert_eq!(r1.method, "POST");
        assert_eq!(r1.body, b"hello");
        assert!(r1.keep_alive);
        assert_eq!(r1.header("HOST"), Some("h:1"));
        let r2 = c.read_request().unwrap().unwrap();
        assert_eq!(r2.path, "/a");
        assert_eq!(r2.query_param("data").as_deref(), Some("x-y"));
        assert_eq!(r2.query_param("z").as_deref(), Some(""));
        assert!(!r2.keep_alive);
        assert!(c.read_request().unwrap().is_none());
    }

    #[test]
    fn absolute_form_and_bare_lf() {
        let mut c = conn("GET http://example.com/healthz?x=1 HTTP/1.0\nHost: e\n\n");
        let r = c.read_request().unwrap().unwrap();
        assert_eq!(r.path, "/healthz");
        assert_eq!(r.query, "x=1");
        assert!(!r.keep_alive);
    }

    #[test]
    fn rejects_bad_requests() {
        assert!(conn("GARBAGE\r\n\r\n").read_request().is_err());
        assert!(conn("GET / HTTP/1.1\r\nHost: x").read_request().is_err());
        assert!(conn("GET / HTTP/1.1\r\nContent-Length: abc\r\n\r\n")
            .read_request()
            .is_err());
    }

    #[test]
    fn writes_response() {
        let mut c = conn("");
        let r = Response::text(200, "ok");
        c.write_response(&r, false, true).unwrap();
        let out = String::from_utf8(c.stream.output.clone()).unwrap();
        assert!(out.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(out.contains("Content-Length: 2\r\n"));
        assert!(out.contains("Connection: keep-alive\r\n"));
        assert!(out.ends_with("\r\n\r\nok"));
    }

    #[test]
    fn percent_decoding() {
        assert_eq!(percent_decode("a%20b+c%"), "a b+c%");
        assert_eq!(percent_decode("%zz%41"), "%zzA");
    }
}
