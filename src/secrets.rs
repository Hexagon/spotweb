//! Keeps secrets (API tokens and the like) out of logs, stored job messages and public API
//! responses.
//!
//! Three layers, so a single forgotten call site cannot leak anything:
//! - [`register`]: secret values known at startup (`API_TOKEN`, `SPOTWEB_NEWS_TOKEN`) are masked
//!   wherever they appear, whatever surrounds them.
//! - [`redact`]: also masks values of well-known secret parameters (`securityToken=…`,
//!   `…_TOKEN=…`, `password=…`, `Bearer …`) and passwords in URLs (`https://user:pass@host`).
//!   Applied to every log line by [`RedactingWriter`].
//! - [`Public`]: text meant for public responses (e.g. `/api/v2/status`). Can only be made through
//!   [`Public::new`], which redacts and also drops URL query strings entirely.

use std::borrow::Cow;
use std::io::Write;

use parking_lot::RwLock;

const MASK: &str = "***";

/// Shorter values are not masked: they would match ordinary words and numbers
const MIN_SECRET_LEN: usize = 6;

static SECRETS: RwLock<Vec<String>> = RwLock::new(Vec::new());

/// Masks `value` in everything [`redact`] handles from now on
pub fn register(value: &str) {
    let value = value.trim();
    if value.len() < MIN_SECRET_LEN {
        return;
    }
    let mut s = SECRETS.write();
    if !s.iter().any(|v| v == value) {
        s.push(value.to_string());
        // Longest first, so a secret containing another is masked whole
        s.sort_by_key(|v| std::cmp::Reverse(v.len()));
    }
}

/// Parameter names (lowercase) whose values are always masked after `=` or `: `. A name matches
/// at the start of a word, or after `_`/`-`/`.`, so `API_TOKEN=` and `x-api-key: ` match too.
const KEYS: &[&str] = &[
    "securitytoken",
    "token",
    "access_token",
    "api_key",
    "apikey",
    "api-key",
    "secret",
    "client_secret",
    "password",
    "passwd",
    "pwd",
    "authorization",
];

/// Masks registered secrets, values of known secret parameters, `Bearer` tokens and passwords in
/// URLs. Returns `s` unchanged (borrowed) when there is nothing to mask.
pub fn redact(s: &str) -> Cow<'_, str> {
    let mut out = Cow::Borrowed(s);
    {
        let secrets = SECRETS.read();
        for v in secrets.iter() {
            if out.contains(v.as_str()) {
                out = Cow::Owned(out.replace(v.as_str(), MASK));
            }
        }
    }
    for f in [mask_params, mask_bearer, mask_url_userinfo] {
        if let Some(o) = f(&out) {
            out = Cow::Owned(o);
        }
    }
    out
}

/// [`redact`], and drops the query string of every URL, since a parameter we don't know about
/// could still carry a secret. For text shown publicly.
pub fn public(s: &str) -> String {
    let r = redact(s);
    strip_url_queries(&r).unwrap_or_else(|| r.into_owned())
}

/// Where a secret value ends: at whitespace, a parameter separator or a closing quote/bracket
fn value_end(s: &str) -> usize {
    s.find(|c: char| {
        c.is_whitespace() || matches!(c, '&' | ')' | ']' | '}' | '"' | '\'' | ',' | ';' | '>')
    })
    .unwrap_or(s.len())
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

fn mask_params(s: &str) -> Option<String> {
    let lower = s.to_ascii_lowercase();
    let mut out = String::new();
    let mut last = 0;
    let mut i = 0;
    while i < s.len() {
        let mut matched = None;
        if s.is_char_boundary(i) && !s[..i].chars().next_back().is_some_and(is_word_char) {
            for k in KEYS {
                if !lower[i..].starts_with(k) {
                    continue;
                }
                let after = i + k.len();
                // Allow a closing quote after the key, as in JSON ("token": "…")
                let rest = &s[after..];
                let rest_q = rest.strip_prefix('"').unwrap_or(rest);
                let sep = if rest_q.starts_with('=') {
                    1
                } else if rest_q.starts_with(": ") {
                    2
                } else if rest_q.starts_with(':') {
                    1
                } else {
                    continue;
                };
                let mut start = after + (rest.len() - rest_q.len()) + sep;
                // Skip an opening quote and spaces
                while s[start..].starts_with([' ', '"', '\'']) {
                    start += 1;
                }
                // "Authorization: Bearer x" is handled by mask_bearer, keep the scheme readable
                let v = &s[start..];
                // `get`, not an index: the value may hold multi-byte characters
                let scheme = |name: &str| {
                    v.get(..name.len())
                        .is_some_and(|p| p.eq_ignore_ascii_case(name))
                };
                if scheme("bearer ") {
                    start += 7;
                } else if scheme("basic ") {
                    start += 6;
                }
                let end = start + value_end(&s[start..]);
                if end > start {
                    matched = Some((start, end));
                }
                break;
            }
        }
        if let Some((start, end)) = matched {
            out.push_str(&s[last..start]);
            out.push_str(MASK);
            last = end;
            i = end;
        } else {
            i += 1;
        }
    }
    (last > 0).then(|| {
        out.push_str(&s[last..]);
        out
    })
}

fn mask_bearer(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut last = 0;
    let mut from = 0;
    while let Some(p) = s[from..].find("Bearer ") {
        let start = from + p + "Bearer ".len();
        let end = start + value_end(&s[start..]);
        if end > start && &s[start..end] != MASK {
            out.push_str(&s[last..start]);
            out.push_str(MASK);
            last = end;
        }
        from = end.max(start);
    }
    (last > 0).then(|| {
        out.push_str(&s[last..]);
        out
    })
}

/// `scheme://user:pass@host` -> `scheme://***@host`
fn mask_url_userinfo(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut last = 0;
    let mut from = 0;
    while let Some(p) = s[from..].find("://") {
        let start = from + p + 3;
        let auth_end = start
            + s[start..]
                .find(|c: char| c == '/' || c == '?' || c == '#' || c.is_whitespace())
                .unwrap_or(s.len() - start);
        if let Some(at) = s[start..auth_end].rfind('@') {
            out.push_str(&s[last..start]);
            out.push_str(MASK);
            last = start + at;
        }
        from = auth_end;
    }
    (last > 0).then(|| {
        out.push_str(&s[last..]);
        out
    })
}

/// Drops `?…` (up to the end of the URL) from every `http://`/`https://` URL
fn strip_url_queries(s: &str) -> Option<String> {
    let lower = s.to_ascii_lowercase();
    let mut out = String::new();
    let mut last = 0;
    let mut from = 0;
    while let Some(p) = lower[from..].find("http") {
        let start = from + p;
        let rest = &lower[start..];
        if !(rest.starts_with("http://") || rest.starts_with("https://")) {
            from = start + 4;
            continue;
        }
        let end = start
            + s[start..]
                .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\'' | '>'))
                .unwrap_or(s.len() - start);
        if let Some(q) = s[start..end].find('?') {
            out.push_str(&s[last..start + q]);
            last = end;
        }
        from = end;
    }
    (last > 0).then(|| {
        out.push_str(&s[last..]);
        out
    })
}

/// The kind of error in an error text, from a fixed list. This is all the public status says
/// about what went wrong: the text itself is for the log, since a mask over free text can only
/// hide what it knows about. Recognizes the texts of spotweb's own request errors
/// (`entsoe::RequestError`, `weather::RequestError`) and of a job that timed out or panicked.
pub fn error_class(text: &str) -> &'static str {
    let has = |s: &str| text.contains(s);
    if has("401 Unauthorized") || has("403 Forbidden") {
        "unauthorized"
    } else if has("no ENTSO-e API token") {
        "no_token"
    } else if has("429 rate limited") {
        "rate_limited"
    } else if has("upstream timeout") {
        "upstream_timeout"
    } else if has("no response within") || has("no response in time") || has("timed out after") {
        "timeout"
    } else if has("connection failed") || has("error sending request") {
        "connection"
    } else if let Some(code) = http_status(text) {
        if code >= 500 {
            "http_5xx"
        } else {
            "http_4xx"
        }
    } else if has("panicked") {
        "panic"
    } else {
        "other"
    }
}

/// The status in the first `HTTP nnn` of a text
fn http_status(text: &str) -> Option<u16> {
    text.match_indices("HTTP ").find_map(|(i, m)| {
        let digits = text.get(i + m.len()..i + m.len() + 3)?;
        digits
            .parse::<u16>()
            .ok()
            .filter(|c| (400..600).contains(c))
    })
}

/// Text that is safe to show publicly: secrets masked and URL query strings dropped. Serializes
/// as a plain string; deserializing (e.g. rows stored by older versions) sanitizes again.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Public(String);

impl Public {
    pub fn new(s: &str) -> Self {
        Self(public(s))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for Public {
    fn from(s: &str) -> Self {
        Self::new(s)
    }
}

impl From<String> for Public {
    fn from(s: String) -> Self {
        Self::new(&s)
    }
}

impl std::ops::Deref for Public {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for Public {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl serde::Serialize for Public {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

impl<'de> serde::Deserialize<'de> for Public {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Self::new(&String::deserialize(d)?))
    }
}

/// Log writer that runs every line through [`redact`]. The fmt layer writes each event with
/// one `write_all`, so a secret is never split between two calls.
pub struct RedactingWriter<W>(pub W);

impl<W: Write> Write for RedactingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match std::str::from_utf8(buf) {
            Ok(s) => self.0.write_all(redact(s).as_bytes())?,
            Err(_) => self
                .0
                .write_all(redact(&String::from_utf8_lossy(buf)).as_bytes())?,
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

/// `MakeWriter` for the log subscriber: stdout through [`RedactingWriter`]
pub fn log_writer() -> RedactingWriter<std::io::Stdout> {
    RedactingWriter(std::io::stdout())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_classes_cover_our_own_request_errors() {
        use crate::entsoe::RequestError as E;
        use crate::weather::RequestError as W;
        use std::time::Duration;
        let class = |e: &dyn std::fmt::Display| error_class(&format!("fetching SE3: {e}"));
        assert_eq!(class(&E::Timeout(Duration::from_secs(60))), "timeout");
        assert_eq!(class(&E::Connection("refused".into())), "connection");
        assert_eq!(class(&E::UpstreamTimeout), "upstream_timeout");
        assert_eq!(class(&E::RateLimited), "rate_limited");
        assert_eq!(class(&E::Unauthorized), "unauthorized");
        assert_eq!(class(&E::Http(503)), "http_5xx");
        assert_eq!(class(&E::Http(400)), "http_4xx");
        assert_eq!(class(&W::Timeout), "timeout");
        assert_eq!(class(&W::Connection("reset".into())), "connection");
        assert_eq!(class(&W::RateLimited), "rate_limited");
        assert_eq!(class(&W::Forbidden), "unauthorized");
        assert_eq!(class(&W::Http(500)), "http_5xx");
        assert_eq!(error_class("timed out after 3600s"), "timeout");
        assert_eq!(error_class("panicked: index out of bounds"), "panic");
        assert_eq!(error_class("no ENTSO-e API token (API_TOKEN)"), "no_token");
        assert_eq!(
            error_class("HTTP 2 is not a status, nor is HTTP 200"),
            "other"
        );
        assert_eq!(error_class("<html>anything else</html>"), "other");
        assert_eq!(error_class(""), "other");
    }

    #[test]
    fn masks_registered_values_anywhere() {
        register("reg-secret-9f3a1c");
        assert_eq!(redact("x reg-secret-9f3a1cy"), "x ***y");
        assert_eq!(redact("{\"v\":\"reg-secret-9f3a1c\"}"), "{\"v\":\"***\"}");
        // Too short to register safely
        register("abc");
        assert_eq!(redact("abc"), "abc");
    }

    #[test]
    fn masks_known_params() {
        assert_eq!(
            redact("error sending request for url (https://x/api?securityToken=abc-123&documentType=A44)"),
            "error sending request for url (https://x/api?securityToken=***&documentType=A44)"
        );
        assert_eq!(
            redact("a securityToken=s1 b SECURITYTOKEN=s2"),
            "a securityToken=*** b SECURITYTOKEN=***"
        );
        assert_eq!(
            redact("API_TOKEN=xyz SPOTWEB_NEWS_TOKEN=q"),
            "API_TOKEN=*** SPOTWEB_NEWS_TOKEN=***"
        );
        assert_eq!(
            redact("?api_key=1&password=hunter2"),
            "?api_key=***&password=***"
        );
        assert_eq!(
            redact(r#"{"token": "abc", "x": 1}"#),
            r#"{"token": "***", "x": 1}"#
        );
        assert_eq!(redact("x-api-key: k1"), "x-api-key: ***");
        assert_eq!(
            redact("authorization: Bearer abc.def"),
            "authorization: Bearer ***"
        );
        assert_eq!(
            redact("Authorization: Basic dXNlcjpw"),
            "Authorization: Basic ***"
        );
    }

    #[test]
    fn leaves_ordinary_text() {
        for s in [
            "no token here",
            "securityToken=",
            "monkey=banana tokens=3",
            "missing or wrong token",
            "ENTSO-e: 401 Unauthorized, missing or invalid API token",
            "prices: 3 areas failed, SE3: timed out after 30s",
            "https://web-api.tp.entsoe.eu/api?documentType=A44",
        ] {
            assert_eq!(redact(s), s);
        }
        assert!(matches!(redact("plain"), Cow::Borrowed(_)));
    }

    #[test]
    fn masks_bearer_and_url_passwords() {
        assert_eq!(redact("sent Bearer t0k3n."), "sent Bearer ***");
        assert_eq!(redact("GET https://u:p@host/x"), "GET https://***@host/x");
        assert_eq!(redact("https://host/a@b"), "https://host/a@b");
    }

    #[test]
    fn public_drops_url_queries() {
        assert_eq!(
            public("failed for url (https://x/api?unknownSecret=1&a=b): refused"),
            "failed for url (https://x/api): refused"
        );
        assert_eq!(
            public("see http://a/b and https://c/d?e"),
            "see http://a/b and https://c/d"
        );
        assert_eq!(public("why? because"), "why? because");
    }

    #[test]
    fn public_type_sanitizes_on_every_path() {
        register("pub-secret-77b2e0");
        let p = Public::from("x pub-secret-77b2e0 https://h/?q=1".to_string());
        assert_eq!(p.as_str(), "x *** https://h/");
        let d: Public = serde_json::from_str("\"y pub-secret-77b2e0\"").unwrap();
        assert_eq!(serde_json::to_string(&d).unwrap(), "\"y ***\"");
    }

    #[test]
    fn writer_redacts_log_lines() {
        register("log-secret-31c9aa");
        let mut w = RedactingWriter(Vec::new());
        w.write_all(b"WARN error=\"url?securityToken=log-secret-31c9aa&x\" log-secret-31c9aa\n")
            .unwrap();
        let out = String::from_utf8(w.0).unwrap();
        assert!(!out.contains("log-secret-31c9aa"), "{out}");
        assert_eq!(out, "WARN error=\"url?securityToken=***&x\" ***\n");
    }

    #[test]
    fn log_events_are_redacted_end_to_end() {
        use std::sync::{Arc, Mutex};
        #[derive(Clone, Default)]
        struct Buf(Arc<Mutex<Vec<u8>>>);
        impl Write for Buf {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        register("trace-secret-c0ffee42");
        let buf = Buf::default();
        let w = buf.clone();
        let sub = tracing_subscriber::fmt()
            .with_writer(move || RedactingWriter(w.clone()))
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(sub, || {
            let e =
                "error sending request for url (https://h/api?securityToken=trace-secret-c0ffee42)";
            tracing::error!(error = %e, token = "trace-secret-c0ffee42", "job failed");
        });
        let out = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
        assert!(out.contains("job failed"), "{out}");
        assert!(!out.contains("trace-secret-c0ffee42"), "{out}");
    }

    #[test]
    fn multi_byte_text_is_masked_without_panicking() {
        // Values and surrounding text in any script, also where a scheme name would be cut
        // inside a character
        for (text, masked) in [
            ("token=ååååå", "token=***"),
            ("token=åååå&x=1", "token=***&x=1"),
            ("password: 密码密码密码 end", "password: *** end"),
            (
                "Authorization: Bearer ключ-ключ",
                "Authorization: Bearer ***",
            ),
            ("Authorization: Basic пароль", "Authorization: Basic ***"),
            ("ö token=é", "ö token=***"),
            ("https://användare:lösen@värd/väg", "https://***@värd/väg"),
        ] {
            assert_eq!(redact(text), masked, "{text}");
        }
        for text in ["åäö", "tokenå=1", "é=token", "Bearer", "Bearer é"] {
            let _ = redact(text);
            let _ = public(text);
        }
        assert_eq!(
            public("fel för https://värd/väg?nyckel=hemlig-ä åäö"),
            "fel för https://värd/väg åäö"
        );
    }
}
