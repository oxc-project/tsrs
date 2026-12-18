use std::fmt;
use std::marker::PhantomData;
use std::ops::Deref;
use std::sync::{Mutex, OnceLock};

use rustc_hash::FxHashSet;
use tsrs_core::json::JsonMap;
use tsrs_core::tspath;

use crate::error::Error;
use crate::json::{IsZero, Json, JsonError, JsonKey, Value, is_null, kind_string};
use crate::jsonrpc::ID;
use crate::{CodeActionKind, ErrorCode, Location, MarkupKind, Position, RequestMessage};

// lsp.go:17
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DocumentUri(pub String);

impl DocumentUri {
    // lsp.go:19
    pub fn file_name(&self) -> String {
        let uri = self.0.as_str();
        if tsrs_vfs::bundled::is_bundled(uri) {
            return uri.to_string();
        }
        // `zip:` addresses a path inside a zip archive and parses like a `file:` URI.
        if uri.starts_with("file://") || uri.starts_with("zip:") {
            let Ok((host, path)) = parse_uri_path(uri) else {
                panic!("invalid file URI: {uri}");
            };
            let path = if host.is_empty() {
                fix_windows_uri_path(&path).to_string()
            } else {
                format!("//{host}{path}")
            };
            // Go `RootedPathFromAbsolute` normalizes the path: it resolves `.` and `..` segments and drops a
            // trailing separator. Go panics on a path that is not absolute; `check` rejects such a URI before the
            // server uses it, and other callers keep the decoded path.
            return tspath::try_rooted_path_from_absolute(&path).unwrap_or(path);
        }

        // Leave all other URIs escaped so we can round-trip them.

        let Some((scheme, path)) = uri.split_once(':') else {
            panic!("invalid URI: {uri}");
        };

        let (mut path, suffix) = match path.find(['?', '#']) {
            Some(i) => (&path[..i], &path[i..]),
            None => (path, ""),
        };
        let mut authority = "ts-nul-authority";
        let mut has_authority = false;
        let mut has_path = true;
        if let Some(rest) = path.strip_prefix("//") {
            has_authority = true;
            if let Some((a, p)) = rest.split_once('/') {
                authority = a;
                path = p;
            } else {
                authority = rest;
                path = "";
                has_path = false;
            }
        }
        let encoded_authority = if !has_authority {
            authority.to_string()
        } else if authority == "ts-nul-authority" {
            tspath::force_encode_dynamic_uri_path_segment(authority, false)
        } else {
            tspath::encode_dynamic_uri_path(authority)
        };
        let encoded_path = if has_path {
            tspath::encode_dynamic_uri_path_with_suffix(path, suffix)
        } else {
            tspath::encode_dynamic_uri_no_path(suffix)
        };
        format!(
            "{}{scheme}/{encoded_authority}/{encoded_path}",
            tspath::DYNAMIC_URI_FILE_NAME_PREFIX
        )
    }

    /// tsrs-only: whether `file_name` can turn this URI into a file name. Go takes any string and panics on one it
    /// cannot: in `FileName` on a string without a scheme ("", "not a uri") or a file URI it cannot parse, and in the
    /// file system on a file URI without a path ("file://"). The server checks the URIs a client sends with this
    /// before it uses them, so a bad one is an error instead of the end of the session. Decoding a client's URI
    /// (`unmarshal_uri`) already gives such values a file scheme and a rooted path, as Go does.
    pub fn check(&self) -> Result<(), String> {
        check_uri(&self.0)
    }

    // lsp.go:52
    pub fn path(&self, use_case_sensitive_file_names: bool) -> tspath::Path {
        let file_name = self.file_name();
        tspath::to_path(&file_name, "", use_case_sensitive_file_names)
    }

    // lsp.go:65
    pub fn dynamic_file_name_to_document_uri(file_name: &str) -> Self {
        Self::try_dynamic_file_name_to_document_uri_worker(file_name, false)
            .unwrap_or_else(|| panic!("invalid file name: {file_name}"))
    }

    // lsp.go:73
    pub fn try_dynamic_file_name_to_document_uri(file_name: &str) -> Option<Self> {
        Self::try_dynamic_file_name_to_document_uri_worker(file_name, true)
    }

    fn try_dynamic_file_name_to_document_uri_worker(file_name: &str, strict: bool) -> Option<Self> {
        let encoded = tspath::is_encoded_dynamic_file_name(file_name);
        let rest = if encoded {
            file_name.strip_prefix(tspath::DYNAMIC_URI_FILE_NAME_PREFIX)?
        } else {
            file_name.strip_prefix("^/")?
        };
        let (scheme, rest) = rest.split_once('/')?;
        if strict && scheme.is_empty() {
            return None;
        }
        let (encoded_authority, encoded_path) = rest.split_once('/')?;
        let has_authority = encoded_authority != "ts-nul-authority";
        let authority = if encoded {
            if strict {
                tspath::try_decode_dynamic_uri_path_segment(encoded_authority)?
            } else {
                tspath::decode_dynamic_uri_path_segment(encoded_authority)
            }
        } else {
            encoded_authority.to_string()
        };
        if encoded
            && has_authority
            && let Some(suffix) = tspath::decode_dynamic_uri_no_path(encoded_path)
        {
            return Some(Self(format!("{scheme}://{authority}{suffix}")));
        }
        let path = if encoded {
            if strict {
                tspath::try_decode_dynamic_uri_path(encoded_path)?
            } else {
                tspath::decode_dynamic_uri_path(encoded_path)
            }
        } else {
            encoded_path.to_string()
        };
        if has_authority {
            Some(Self(format!("{scheme}://{authority}/{path}")))
        } else {
            Some(Self(format!("{scheme}:{path}")))
        }
    }
}

impl Deref for DocumentUri {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for DocumentUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for DocumentUri {
    fn from(s: &str) -> DocumentUri {
        DocumentUri(s.to_string())
    }
}

impl From<String> for DocumentUri {
    fn from(s: String) -> DocumentUri {
        DocumentUri(s)
    }
}

impl Json for DocumentUri {
    const GO_TYPE: &'static str = "lsproto.DocumentUri";

    fn to_json(&self) -> Value {
        Value::String(self.0.clone())
    }

    // lsp.go:21
    fn from_json(v: &Value) -> Result<Self, JsonError> {
        unmarshal_uri(v, Self::GO_TYPE).map(DocumentUri)
    }
}

// lsp.go:30. `go_type` is the receiver's type, which json/v2 names in the error a method returns.
fn unmarshal_uri(v: &Value, go_type: &str) -> Result<String, JsonError> {
    let value = crate::json::decode_string(v, "string")?;
    normalize_uri(value).map_err(|err| JsonError::method(go_type, err))
}

// The part of lsp.go:30 `unmarshalURI` after the string is decoded; the error is the text Go's method returns.
fn normalize_uri(value: &str) -> Result<String, String> {
    let invalid = |detail: &str| {
        format!(
            "invalid URI {}{detail}",
            tsrs_core::gocompat::quote(value.as_bytes(), tsrs_core::gocompat::QuoteStyle::Go)
        )
    };

    let Ok(mut parsed) = parse_url(value) else {
        return Err(invalid(""));
    };
    // Match vscode-uri's compatibility behavior, which is used by
    // vscode-languageclient: schemeless values use the file scheme, and file
    // URI paths are resolved against the root.
    if parsed.scheme.is_empty() {
        parsed.scheme = "file".to_string();
    }
    if parsed.scheme == "file" {
        parsed.omit_host = false;
        if !parsed.opaque.is_empty() {
            let Ok(path) = path_unescape(&parsed.opaque) else {
                return Err(invalid(""));
            };
            parsed.path = path;
            parsed.opaque = String::new();
        }
        if parsed.path.is_empty() {
            parsed.path = b"/".to_vec();
        } else if parsed.path[0] != b'/' {
            parsed.path.insert(0, b'/');
        }
        if parsed.host.is_empty() && parsed.path.starts_with(b"//") {
            return Err(invalid(": path cannot start with // without an authority"));
        }
        return Ok(parsed.string());
    }

    Ok(value.to_string())
}

impl DocumentUri {
    /// Go `json.Unmarshal` of a JSON string into a `DocumentUri` (lsp.go:21) for a caller that has decoded the
    /// string itself (proto.go `DocumentIdentifier.UnmarshalJSONFrom`): the normalized URI, or the error text
    /// `unmarshalURI` returns, which json/v2 reports as `cannot unmarshal into Go lsproto.DocumentUri`.
    pub fn from_json_string(value: &str) -> Result<DocumentUri, String> {
        normalize_uri(value).map(DocumentUri)
    }
}

// tsrs-only (`DocumentUri::check`).
fn check_uri(uri: &str) -> Result<(), String> {
    if tsrs_vfs::bundled::is_bundled(uri) {
        return Ok(());
    }
    if uri.starts_with("file://") || uri.starts_with("zip:") {
        let (host, path) = parse_uri_path(uri)
            .map_err(|err| format!("invalid file URI {uri:?}: {err}"))?;
        if host.is_empty() && !tspath::path_is_absolute(fix_windows_uri_path(&path)) {
            return Err(format!("file URI {uri:?} has no absolute path"));
        }
        return Ok(());
    }
    let Some((scheme, _path)) = uri.split_once(':') else {
        return Err(format!("invalid URI {uri:?}: no scheme"));
    };
    let mut chars = scheme.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return Err(format!("invalid URI {uri:?}: bad scheme"));
    }
    Ok(())
}

impl JsonKey for DocumentUri {
    const GO_KEY_TYPE: &'static str = "lsproto.DocumentUri";

    fn key_string(&self) -> &str {
        &self.0
    }

    // json/v2 decodes a map key with the key type's `UnmarshalJSONFrom` (lsp.go:21).
    fn from_key(s: &str) -> Result<Self, JsonError> {
        unmarshal_uri(&Value::String(s.to_string()), Self::GO_KEY_TYPE).map(DocumentUri)
    }
}

impl IsZero for DocumentUri {
    fn is_zero(&self) -> bool {
        self.0.is_empty()
    }
}

// Go `url.Parse` as far as `FileName` uses it: the host and the unescaped path of a `file://` URI.
/// The host and unescaped path of a `file:` or `zip:` URI (Go `url.Parse`).
fn parse_uri_path(raw_url: &str) -> Result<(String, String), String> {
    let parsed = parse_url(raw_url)?;
    Ok((
        tsrs_core::utf8::from_utf8_lossy(&parsed.host).into_owned(),
        tsrs_core::utf8::from_utf8_lossy(&parsed.path).into_owned(),
    ))
}

// Go net/url `URL`. The decoded parts (host, path, fragment, user info) are bytes, as Go's strings are.
#[derive(Default)]
struct Url {
    scheme: String,
    opaque: String,
    user: Option<Userinfo>,
    host: Vec<u8>,
    path: Vec<u8>,
    fragment: Vec<u8>,
    raw_query: String,
    raw_path: String,
    raw_fragment: String,
    force_query: bool,
    omit_host: bool,
}

// Go net/url `Userinfo`; `password` is set when the user info has a `:`.
struct Userinfo {
    username: Vec<u8>,
    password: Option<Vec<u8>>,
}

impl Userinfo {
    // Go net/url `Userinfo.String`.
    fn string(&self) -> Vec<u8> {
        let mut s = escape(&self.username, Encoding::UserPassword);
        if let Some(password) = &self.password {
            s.push(b':');
            s.extend(escape(password, Encoding::UserPassword));
        }
        s
    }
}

// Go net/url `getScheme`.
fn get_scheme(raw_url: &str) -> Result<(&str, &str), String> {
    for (i, c) in raw_url.bytes().enumerate() {
        match c {
            b'a'..=b'z' | b'A'..=b'Z' => {}
            b'0'..=b'9' | b'+' | b'-' | b'.' => {
                if i == 0 {
                    return Ok(("", raw_url));
                }
            }
            b':' => {
                if i == 0 {
                    return Err("missing protocol scheme".to_string());
                }
                return Ok((&raw_url[..i], &raw_url[i + 1..]));
            }
            // we have encountered an invalid character,
            // so there is no valid scheme
            _ => return Ok(("", raw_url)),
        }
    }
    Ok(("", raw_url))
}

// Go net/url `Parse`. The error is the inner one, without the `parse "<url>": ` prefix of Go's `url.Error`.
fn parse_url(raw_url: &str) -> Result<Url, String> {
    // Cut off #frag
    let (u, frag) = raw_url.split_once('#').unwrap_or((raw_url, ""));
    let mut url = parse(u)?;
    if frag.is_empty() {
        return Ok(url);
    }
    url.set_fragment(frag)?;
    Ok(url)
}

// Go net/url `parse` with viaRequest false.
fn parse(raw_url: &str) -> Result<Url, String> {
    if raw_url.bytes().any(|b| b < b' ' || b == 0x7f) {
        return Err("net/url: invalid control character in URL".to_string());
    }
    let mut url = Url::default();

    if raw_url == "*" {
        url.path = b"*".to_vec();
        return Ok(url);
    }

    // Split off possible leading "http:", "mailto:", etc.
    // Cannot contain escaped characters.
    let (scheme, mut rest) = get_scheme(raw_url)?;
    url.scheme = scheme.to_ascii_lowercase();

    if rest.ends_with('?') && rest.matches('?').count() == 1 {
        url.force_query = true;
        rest = &rest[..rest.len() - 1];
    } else if let Some((path, query)) = rest.split_once('?') {
        rest = path;
        url.raw_query = query.to_string();
    }

    if !rest.starts_with('/') {
        if !url.scheme.is_empty() {
            // We consider rootless paths per RFC 3986 as opaque.
            url.opaque = rest.to_string();
            return Ok(url);
        }

        // Avoid confusion with malformed schemes, like cache_object:foo/bar.
        // See golang.org/issue/16822.
        //
        // RFC 3986, §3.3:
        // In addition, a URI reference (Section 4.1) may be a relative-path reference,
        // in which case the first path segment cannot contain a colon (":") character.
        let segment = rest.split_once('/').map_or(rest, |(segment, _)| segment);
        if segment.contains(':') {
            // First path segment has colon. Not allowed in relative URL.
            return Err("first path segment in URL cannot contain colon".to_string());
        }
    }

    if (!url.scheme.is_empty() || !rest.starts_with("///")) && rest.starts_with("//") {
        let mut authority = &rest[2..];
        rest = "";
        if let Some(i) = authority.find('/') {
            (authority, rest) = (&authority[..i], &authority[i..]);
        }
        (url.user, url.host) = parse_authority(&url.scheme, authority)?;
    } else if !url.scheme.is_empty() && rest.starts_with('/') {
        // OmitHost is set to true when rawURL has an empty host (authority).
        // See golang.org/issue/46059.
        url.omit_host = true;
    }

    // Set Path and, optionally, RawPath.
    // RawPath is a hint of the encoding of Path. We don't want to set it if
    // the default escaping of Path is equivalent, to help make sure that people
    // don't rely on it in general.
    url.set_path(rest)?;
    Ok(url)
}

// Go net/url `parseAuthority`.
fn parse_authority(scheme: &str, authority: &str) -> Result<(Option<Userinfo>, Vec<u8>), String> {
    let i = authority.rfind('@');
    let host = match i {
        None => parse_host(scheme, authority)?,
        Some(i) => parse_host(scheme, &authority[i + 1..])?,
    };
    let Some(i) = i else {
        return Ok((None, host));
    };
    let userinfo = &authority[..i];
    if !valid_userinfo(userinfo) {
        return Err("net/url: invalid userinfo".to_string());
    }
    let user = match userinfo.split_once(':') {
        None => Userinfo { username: unescape(userinfo, Encoding::UserPassword)?, password: None },
        Some((username, password)) => Userinfo {
            username: unescape(username, Encoding::UserPassword)?,
            password: Some(unescape(password, Encoding::UserPassword)?),
        },
    };
    Ok((Some(user), host))
}

// Go net/url `parseHost`: host[:port], without user information.
fn parse_host(scheme: &str, host: &str) -> Result<Vec<u8>, String> {
    match host.rfind('[') {
        Some(i) if i > 0 => Err("invalid IP-literal".to_string()),
        Some(_) => {
            // Parse an IP-Literal in RFC 3986 and RFC 6874.
            // E.g., "[fe80::1]", "[fe80::1%25en0]", "[fe80::1]:80".
            let Some(close) = host.rfind(']') else {
                return Err("missing ']' in host".to_string());
            };
            let colon_port = &host[close + 1..];
            if !valid_optional_port(colon_port) {
                return Err(format!("invalid port {} after host", go_quote(colon_port.as_bytes())));
            }
            let unescaped_colon_port = unescape(colon_port, Encoding::Host)?;
            let hostname = &host[1..close];
            // RFC 6874 defines that %25 (%-encoded percent) introduces
            // the zone identifier, and the zone identifier can use basically
            // any %-encoding it likes. That's different from the host, which
            // can only %-encode non-ASCII bytes.
            // We do impose some restrictions on the zone, to avoid stupidity
            // like newlines.
            let unescaped_hostname = match hostname.find("%25") {
                Some(zone) => {
                    let mut host_part = unescape(&hostname[..zone], Encoding::Host)?;
                    host_part.extend(unescape(&hostname[zone..], Encoding::Zone)?);
                    host_part
                }
                None => unescape(hostname, Encoding::Host)?,
            };
            // Per RFC 3986, only a host identified by a valid
            // IPv6 address can be enclosed by square brackets.
            // This excludes any IPv4, but notably not IPv4-mapped addresses.
            if parse_addr_is4(&unescaped_hostname).map_err(|err| format!("invalid host: {err}"))? {
                return Err("invalid IP-literal".to_string());
            }
            let mut out =
                Vec::with_capacity(unescaped_hostname.len() + unescaped_colon_port.len() + 2);
            out.push(b'[');
            out.extend(unescaped_hostname);
            out.push(b']');
            out.extend(unescaped_colon_port);
            Ok(out)
        }
        None => {
            if let Some(mut i) = host.find(':') {
                let last_colon = host.rfind(':').unwrap_or(i);
                // RFC 3986 does not allow colons to appear in the host subcomponent.
                // Go keeps permitting them (comma-separated host lists) except in http and https URLs, where its
                // default (the `urlstrictcolons` setting) checks the port from the first colon.
                if last_colon != i && scheme != "http" && scheme != "https" {
                    i = last_colon;
                }
                let colon_port = &host[i..];
                if !valid_optional_port(colon_port) {
                    return Err(format!(
                        "invalid port {} after host",
                        go_quote(colon_port.as_bytes())
                    ));
                }
            }
            unescape(host, Encoding::Host)
        }
    }
}

// Go `netip.ParseAddr` as far as `parseHost` uses it: whether the address is IPv4 (else IPv6, with an optional
// non-empty zone). Rust's address parsers accept the same forms as netip's; the error does not repeat netip's detail.
fn parse_addr_is4(addr: &[u8]) -> Result<bool, String> {
    let invalid = || format!("ParseAddr({}): unable to parse IP", go_quote(addr));
    let s = std::str::from_utf8(addr).map_err(|_| invalid())?;
    match s.bytes().find(|b| matches!(b, b'.' | b':' | b'%')) {
        Some(b'.') => s.parse::<std::net::Ipv4Addr>().map(|_| true).map_err(|_| invalid()),
        Some(b':') => {
            let ip = match s.split_once('%') {
                Some((_, "")) => return Err(invalid()),
                Some((ip, _zone)) => ip,
                None => s,
            };
            ip.parse::<std::net::Ipv6Addr>().map(|_| false).map_err(|_| invalid())
        }
        _ => Err(invalid()),
    }
}

impl Url {
    // Go net/url `URL.setPath`.
    fn set_path(&mut self, p: &str) -> Result<(), String> {
        let path = unescape(p, Encoding::Path)?;
        self.raw_path = if escape(&path, Encoding::Path) == p.as_bytes() {
            // Default encoding is fine.
            String::new()
        } else {
            p.to_string()
        };
        self.path = path;
        Ok(())
    }

    // Go net/url `URL.EscapedPath`.
    fn escaped_path(&self) -> Vec<u8> {
        if !self.raw_path.is_empty()
            && valid_encoded(&self.raw_path, Encoding::Path)
            && unescape(&self.raw_path, Encoding::Path).is_ok_and(|p| p == self.path)
        {
            return self.raw_path.as_bytes().to_vec();
        }
        if self.path == b"*" {
            return b"*".to_vec(); // don't escape (Issue 11202)
        }
        escape(&self.path, Encoding::Path)
    }

    // Go net/url `URL.setFragment`.
    fn set_fragment(&mut self, f: &str) -> Result<(), String> {
        let frag = unescape(f, Encoding::Fragment)?;
        self.raw_fragment = if escape(&frag, Encoding::Fragment) == f.as_bytes() {
            // Default encoding is fine.
            String::new()
        } else {
            f.to_string()
        };
        self.fragment = frag;
        Ok(())
    }

    // Go net/url `URL.EscapedFragment`.
    fn escaped_fragment(&self) -> Vec<u8> {
        if !self.raw_fragment.is_empty()
            && valid_encoded(&self.raw_fragment, Encoding::Fragment)
            && unescape(&self.raw_fragment, Encoding::Fragment).is_ok_and(|f| f == self.fragment)
        {
            return self.raw_fragment.as_bytes().to_vec();
        }
        escape(&self.fragment, Encoding::Fragment)
    }

    // Go net/url `URL.String`.
    fn string(&self) -> String {
        let mut buf: Vec<u8> = Vec::new();
        if !self.scheme.is_empty() {
            buf.extend(self.scheme.as_bytes());
            buf.push(b':');
        }
        if self.opaque.is_empty() {
            if !self.scheme.is_empty() || !self.host.is_empty() || self.user.is_some() {
                if self.omit_host && self.host.is_empty() && self.user.is_none() {
                    // omit empty host
                } else {
                    if !self.host.is_empty() || !self.path.is_empty() || self.user.is_some() {
                        buf.extend(b"//");
                    }
                    if let Some(ui) = &self.user {
                        buf.extend(ui.string());
                        buf.push(b'@');
                    }
                    if !self.host.is_empty() {
                        buf.extend(escape(&self.host, Encoding::Host));
                    }
                }
            }
            let escaped_path = self.escaped_path();
            let mut path = escaped_path.as_slice();
            if self.omit_host
                && self.host.is_empty()
                && self.user.is_none()
                && path.starts_with(b"//")
            {
                // Escape the first / in a path starting with "//" and no authority
                // so that re-parsing the URL doesn't turn the path into an authority
                // (e.g., Path="//host/p" producing "http://host/p").
                buf.extend(b"%2F");
                path = &path[1..];
            }
            if !path.is_empty() && path[0] != b'/' && !self.host.is_empty() {
                buf.push(b'/');
            }
            if buf.is_empty() {
                // RFC 3986 §4.2
                // A path segment that contains a colon character (e.g., "this:that")
                // cannot be used as the first segment of a relative-path reference, as
                // it would be mistaken for a scheme name. Such a segment must be
                // preceded by a dot-segment (e.g., "./this:that") to make a relative-
                // path reference.
                let segment = path.split(|&b| b == b'/').next().unwrap_or_default();
                if segment.contains(&b':') {
                    buf.extend(b"./");
                }
            }
            buf.extend(path);
        } else {
            buf.extend(self.opaque.as_bytes());
        }
        if self.force_query || !self.raw_query.is_empty() {
            buf.push(b'?');
            buf.extend(self.raw_query.as_bytes());
        }
        if !self.fragment.is_empty() {
            buf.push(b'#');
            buf.extend(self.escaped_fragment());
        }
        // Escaping leaves only ASCII; the raw parts are slices of the parsed string.
        tsrs_core::utf8::into_string(buf).expect("a URL string is UTF-8")
    }
}

// Go net/url `validUserinfo`.
fn valid_userinfo(s: &str) -> bool {
    s.chars().all(|r| {
        r.is_ascii_alphanumeric()
            || matches!(
                r,
                '-' | '.'
                    | '_'
                    | ':'
                    | '~'
                    | '!'
                    | '$'
                    | '&'
                    | '\''
                    | '('
                    | ')'
                    | '*'
                    | '+'
                    | ','
                    | ';'
                    | '='
                    | '%'
                    | '@'
            )
    })
}

// Go net/url `validOptionalPort`.
fn valid_optional_port(port: &str) -> bool {
    if port.is_empty() {
        return true;
    }
    if !port.starts_with(':') {
        return false;
    }
    port[1..].bytes().all(|b| b.is_ascii_digit())
}

// Go net/url `validEncoded`.
fn valid_encoded(s: &str, mode: Encoding) -> bool {
    s.bytes().all(|c| match c {
        // RFC 3986, Appendix A.
        // pchar = unreserved / pct-encoded / sub-delims / ":" / "@".
        // shouldEscape is not quite compliant with the RFC,
        // so we check the sub-delims ourselves and let
        // shouldEscape handle the others.
        // [ and ] are not specified in RFC 3986 but left alone by modern browsers; % is percent encoded, will decode.
        b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'=' | b':'
        | b'@' | b'[' | b']' | b'%' => true,
        _ => !should_escape(c, mode),
    })
}

// Go net/url `encoding`, the modes these URL parts use.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Encoding {
    Path,
    UserPassword,
    Host,
    Zone,
    Fragment,
}

// Go net/url `shouldEscape` (the rule its generated table encodes).
fn should_escape(c: u8, mode: Encoding) -> bool {
    // §2.3 Unreserved characters (alphanum)
    if c.is_ascii_alphanumeric() {
        return false;
    }

    if mode == Encoding::Host || mode == Encoding::Zone {
        // §3.2.2 Host allows
        //	sub-delims = "!" / "$" / "&" / "'" / "(" / ")" / "*" / "+" / "," / ";" / "="
        // as part of reg-name.
        // We add : because we include :port as part of host.
        // We add [ ] because we include [ipv6]:port as part of host.
        // We add < > because they're the only characters left that
        // we could possibly allow, and Parse will reject them if we
        // escape them (because hosts can't use %-encoding for
        // ASCII bytes).
        if matches!(
            c,
            b'!' | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b':'
                | b'['
                | b']'
                | b'<'
                | b'>'
                | b'"'
        ) {
            return false;
        }
    }

    match c {
        // §2.3 Unreserved characters (mark)
        b'-' | b'_' | b'.' | b'~' => return false,
        // §2.2 Reserved characters (reserved)
        b'$' | b'&' | b'+' | b',' | b'/' | b':' | b';' | b'=' | b'?' | b'@' => {
            // Different sections of the URL allow a few of
            // the reserved characters to appear unescaped.
            match mode {
                // §3.3: this package only manipulates the path as a whole, so only ? is escaped.
                Encoding::Path => return c == b'?',
                // §3.2.1: the parsing of userinfo treats ':' as special so we must escape that too.
                Encoding::UserPassword => return matches!(c, b'@' | b'/' | b'?' | b':'),
                // §4.1: the grammar allows everything, so escape nothing.
                Encoding::Fragment => return false,
                Encoding::Host | Encoding::Zone => {}
            }
        }
        _ => {}
    }

    // RFC 3986 §2.2 allows not escaping sub-delims. A subset of sub-delims are
    // included in reserved from RFC 2396 §2.2. The remaining sub-delims do not
    // need to be escaped. To minimize potential breakage, we apply two restrictions:
    // (1) we always escape sub-delims outside of the fragment, and (2) we always
    // escape single quote to avoid breaking callers that had previously assumed that
    // single quotes would be escaped. See issue #19917.
    if mode == Encoding::Fragment && matches!(c, b'!' | b'(' | b')' | b'*') {
        return false;
    }

    // Everything else must be escaped.
    true
}

fn unhex(c: u8) -> u8 {
    (c as char).to_digit(16).unwrap() as u8
}

// Go net/url `PathUnescape`. Go passes `encodePathSegment`, which `unescape` treats like `encodePath`.
fn path_unescape(s: &str) -> Result<Vec<u8>, String> {
    unescape(s, Encoding::Path)
}

// Go net/url `unescape`, returning bytes as Go's string does.
fn unescape(s: &str, mode: Encoding) -> Result<Vec<u8>, String> {
    let b = s.as_bytes();
    let mut n = 0;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' => {
                n += 1;
                if i + 2 >= b.len()
                    || !b[i + 1].is_ascii_hexdigit()
                    || !b[i + 2].is_ascii_hexdigit()
                {
                    let end = (i + 3).min(b.len());
                    return Err(format!("invalid URL escape {}", go_quote(&b[i..end])));
                }
                if mode == Encoding::Host && unhex(b[i + 1]) < 8 && &b[i..i + 3] != b"%25" {
                    return Err(format!("invalid URL escape {}", go_quote(&b[i..i + 3])));
                }
                if mode == Encoding::Zone {
                    let v = (unhex(b[i + 1]) << 4) | unhex(b[i + 2]);
                    if &b[i..i + 3] != b"%25" && v != b' ' && should_escape(v, Encoding::Host) {
                        return Err(format!("invalid URL escape {}", go_quote(&b[i..i + 3])));
                    }
                }
                i += 3;
            }
            c => {
                if (mode == Encoding::Host || mode == Encoding::Zone)
                    && c < 0x80
                    && should_escape(c, mode)
                {
                    return Err(format!("invalid character {} in host name", go_quote(&b[i..=i])));
                }
                i += 1;
            }
        }
    }
    if n == 0 {
        return Ok(b.to_vec());
    }
    let mut t = Vec::with_capacity(b.len() - 2 * n);
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            t.push((unhex(b[i + 1]) << 4) | unhex(b[i + 2]));
            i += 3;
        } else {
            t.push(b[i]);
            i += 1;
        }
    }
    Ok(t)
}

// Go net/url `escape`.
fn escape(s: &[u8], mode: Encoding) -> Vec<u8> {
    const UPPERHEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut t = Vec::with_capacity(s.len());
    for &c in s {
        if should_escape(c, mode) {
            t.extend([b'%', UPPERHEX[usize::from(c >> 4)], UPPERHEX[usize::from(c & 15)]]);
        } else {
            t.push(c);
        }
    }
    t
}

// Go `strconv.Quote` (as `%q` formats a string or byte slice).
pub(crate) fn go_quote(b: &[u8]) -> String {
    tsrs_core::gocompat::quote(b, tsrs_core::gocompat::QuoteStyle::Lsp)
}

// lsp.go:57
fn fix_windows_uri_path(path: &str) -> &str {
    if let Some(rest) = path.strip_prefix('/') {
        let b = rest.as_bytes();
        if b.len() >= 2 && tspath::is_volume_character(b[0]) && b[1] == b':' {
            return rest;
        }
    }
    path
}

// lsp.go:66
pub trait HasTextDocumentURI {
    fn text_document_uri(&self) -> &DocumentUri;
}

// lsp.go:70
pub trait HasTextDocumentPosition: HasTextDocumentURI {
    fn text_document_position(&self) -> Position;
}

// lsp.go:75
pub trait HasLocations {
    fn get_locations(&self) -> Option<&Vec<Location>>;
}

// lsp.go:79
pub trait HasLocation {
    fn get_location(&self) -> Location;
}

// lsp.go:83
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[expect(
    clippy::upper_case_acronyms,
    reason = "The name matches the upstream Go or protocol vocabulary."
)]
pub struct URI(pub String);

impl Deref for URI {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for URI {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Json for URI {
    const GO_TYPE: &'static str = "lsproto.URI";

    fn to_json(&self) -> Value {
        Value::String(self.0.clone())
    }

    // lsp.go:220
    fn from_json(v: &Value) -> Result<Self, JsonError> {
        unmarshal_uri(v, Self::GO_TYPE).map(URI)
    }
}

impl IsZero for URI {
    fn is_zero(&self) -> bool {
        self.0.is_empty()
    }
}

// lsp.go:85. Method names and string enumeration values are open sets of short strings; they are
// interned so that the types stay `Copy` and the known values can be matched as constants.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Method(pub &'static str);

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl Json for Method {
    const GO_TYPE: &'static str = "lsproto.Method";

    fn to_json(&self) -> Value {
        Value::String(self.0.to_string())
    }

    fn from_json(v: &Value) -> Result<Self, JsonError> {
        crate::json::decode_string(v, Self::GO_TYPE).map(Method::from_str)
    }
}

impl IsZero for Method {
    fn is_zero(&self) -> bool {
        self.0.is_empty()
    }
}

// The process-lifetime string for `s` (Go converts a decoded string to a named string type).
pub(crate) fn intern(s: &str) -> &'static str {
    static TABLE: OnceLock<Mutex<FxHashSet<&'static str>>> = OnceLock::new();

    if s.is_empty() {
        return "";
    }
    let mut table = TABLE.get_or_init(Default::default).lock().unwrap();
    if let Some(interned) = table.get(s) {
        return interned;
    }
    let interned: &'static str = Box::leak(s.to_string().into_boxed_str());
    table.insert(interned);
    interned
}

// lsp.go:87
pub(crate) fn err_not_object(k: u8) -> String {
    format!("expected object start, but encountered {}", kind_string(k))
}

// lsp.go:91
pub(crate) fn err_null(field: &str) -> String {
    format!("null value is not allowed for field {}", go_quote(field.as_bytes()))
}

// lsp.go:95
pub(crate) fn err_missing(props: &[&str]) -> String {
    format!("missing required properties: {}", props.join(", "))
}

// lsp.go:99
pub(crate) fn err_invalid_kind(type_name: &str, got: u8) -> String {
    format!("invalid {}: got {}", type_name, kind_string(got))
}

// lsp.go:103
pub(crate) fn err_invalid_value(type_name: &str, data: &Value) -> String {
    format!("invalid {}: {}", type_name, tsrs_core::json::marshal(data).unwrap_or_default())
}

// lsp.go:107
pub(crate) fn err_literal_mismatch(type_name: &str, expected: &str, got: &Value) -> String {
    format!(
        "expected {} value {}, got {}",
        type_name,
        expected,
        tsrs_core::json::marshal(got).unwrap_or_default()
    )
}

// lsp.go:111
pub(crate) fn assert_only_one(message: &str, count: usize) {
    assert!(count == 1, "{}", message);
}

// lsp.go:117
pub(crate) fn assert_at_most_one(message: &str, count: usize) {
    assert!(count <= 1, "{}", message);
}

// lsp.go:131: the value of a top-level field of a JSON object; None if `data` is not an object or has
// no such field. (Go's jsonKeyCheck compares raw key tokens; decoded keys are compared directly.)

// lsp.go:161: the index in `keys` of the first top-level key of the object (in document order) that is
// one of `keys`.
pub(crate) fn json_object_has_key(data: &Value, keys: &[&str]) -> Option<usize> {
    let Value::Object(members) = data else {
        return None;
    };
    if let Some(i) = members.keys().find_map(|name| keys.iter().position(|key| name == *key)) {
        return Some(i);
    }
    None
}

// Inspired by https://www.youtube.com/watch?v=dab3I-HcTVk

// lsp.go:188
pub struct RequestInfo<Params, Resp> {
    _marker: PhantomData<fn() -> (Params, Resp)>,
    pub method: Method,
}

impl<Params, Resp> Clone for RequestInfo<Params, Resp> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<Params, Resp> Copy for RequestInfo<Params, Resp> {}

impl<Params, Resp> RequestInfo<Params, Resp> {
    pub const fn new(method: Method) -> Self {
        RequestInfo { _marker: PhantomData, method }
    }
}

impl<Params: Json, Resp: Json> RequestInfo<Params, Resp> {
    // lsp.go:194. `result` is a response's raw result (None when the response had none).
    #[expect(
        clippy::unused_self,
        reason = "RequestInfo exposes typed request and response codecs through the same instance API."
    )]
    pub fn unmarshal_result(&self, result: Option<&Value>) -> Result<Resp, JsonError> {
        let Some(raw) = result else {
            return Err(JsonError::plain("unexpected EOF"));
        };
        Resp::from_json(raw)
    }

    // lsp.go:207
    #[expect(
        clippy::needless_pass_by_value,
        reason = "Go stores params in the message; senders hand over params built for it"
    )]
    pub fn new_request_message(&self, id: Option<ID>, params: Params) -> RequestMessage {
        RequestMessage {
            id,
            method: self.method,
            params: Some(params.to_json()),
            ..Default::default()
        }
    }
}

// lsp.go:215
pub struct NotificationInfo<Params> {
    _marker: PhantomData<fn() -> Params>,
    pub method: Method,
}

impl<Params> Clone for NotificationInfo<Params> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<Params> Copy for NotificationInfo<Params> {}

impl<Params> NotificationInfo<Params> {
    pub(crate) const fn new(method: Method) -> Self {
        NotificationInfo { _marker: PhantomData, method }
    }
}

impl<Params: Json> NotificationInfo<Params> {
    // lsp.go:220
    #[expect(
        clippy::needless_pass_by_value,
        reason = "Go stores params in the message; senders hand over params built for it"
    )]
    pub fn new_notification_message(&self, params: Params) -> RequestMessage {
        RequestMessage {
            id: None,
            method: self.method,
            params: Some(params.to_json()),
            ..Default::default()
        }
    }
}

impl RequestMessage {
    // lsp.go:235
    // UnmarshalParams decodes the params of an inbound request or notification
    // message into the requested type. Inbound messages store their params as a
    // raw value (see Message's decoding); decoding is deferred to the point of
    // dispatch.
    //
    // A NoParams method must be given no params; every other method must be given
    // params as an object or array. A violation returns ErrorCodeInvalidParams.
    pub fn unmarshal_params<T: Json + Default>(&self) -> Result<T, Error> {
        let raw = self.params.as_ref();

        // Whether the method was declared with NoParams.
        if T::IS_NO_PARAMS {
            if let Some(raw) = raw {
                return Err(Error::wrap_code(
                    ErrorCode::INVALID_PARAMS,
                    Error::new(format!(
                        "expected no params, got {}",
                        tsrs_core::json::marshal(raw).unwrap_or_default()
                    )),
                ));
            }
            return Ok(T::default());
        }

        // The base protocol defines params as `array | object`; reject anything else
        // (absent, null, or a scalar).
        let Some(raw @ (Value::Object(_) | Value::Array(_))) = raw else {
            return Err(Error::wrap_code(
                ErrorCode::INVALID_PARAMS,
                Error::new("params must be an object or array"),
            ));
        };
        T::from_json(raw).map_err(|err| Error::wrap_code(ErrorCode::INVALID_PARAMS, err))
    }
}

// lsp.go:266
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Null;

impl Json for Null {
    const GO_TYPE: &'static str = "lsproto.Null";

    // lsp.go:279
    fn to_json(&self) -> Value {
        Value::Null
    }

    // lsp.go:268
    fn from_json(v: &Value) -> Result<Self, JsonError> {
        if !is_null(v) {
            return Err(JsonError::method(
                Self::GO_TYPE,
                format!("expected null, got {}", tsrs_core::json::marshal(v).unwrap_or_default()),
            ));
        }
        Ok(Null)
    }
}

// lsp.go:283
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct NoParams;

impl Json for NoParams {
    const GO_TYPE: &'static str = "lsproto.NoParams";
    const IS_NO_PARAMS: bool = true;

    fn to_json(&self) -> Value {
        Value::Object(JsonMap::new())
    }

    fn from_json(v: &Value) -> Result<Self, JsonError> {
        crate::structcodec::struct_members(v, Self::GO_TYPE, false)?;
        Ok(NoParams)
    }
}

struct ClientCapabilitiesKey(std::sync::Arc<crate::ResolvedClientCapabilities>);

// lsp.go:289
pub fn with_client_capabilities(
    ctx: &tsrs_core::context::Context,
    caps: std::sync::Arc<crate::ResolvedClientCapabilities>,
) -> tsrs_core::context::Context {
    ctx.with_value(ClientCapabilitiesKey(caps))
}

// lsp.go:293
pub fn get_client_capabilities(
    ctx: &tsrs_core::context::Context,
) -> std::sync::Arc<crate::ResolvedClientCapabilities> {
    if let Some(caps) = ctx.value::<ClientCapabilitiesKey>() {
        return std::sync::Arc::clone(&caps.0);
    }
    std::sync::Arc::new(crate::ResolvedClientCapabilities::default())
}

// lsp.go:285
impl IsZero for NoParams {
    fn is_zero(&self) -> bool {
        true
    }
}

// Go's anonymous `struct{}` (the `{}` literal type of the meta model).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct EmptyObject;

impl Json for EmptyObject {
    const GO_TYPE: &'static str = "struct {}";

    fn to_json(&self) -> Value {
        Value::Object(JsonMap::new())
    }

    fn from_json(v: &Value) -> Result<Self, JsonError> {
        crate::structcodec::struct_members(v, Self::GO_TYPE, false)?;
        Ok(EmptyObject)
    }
}

// lsp.go:302
// PreferredMarkupKind returns the first (most preferred) markup kind from the given formats,
// or MarkupKindPlainText if the slice is empty.
pub fn preferred_markup_kind(formats: &[MarkupKind]) -> MarkupKind {
    if !formats.is_empty() {
        return formats[0];
    }
    MarkupKind::PLAIN_TEXT
}

impl CodeActionKind {
    // lsp.go:310
    // Contains reports whether other is this code action kind or one of its children.
    pub fn contains(self, other: CodeActionKind) -> bool {
        self == other
            || self == CodeActionKind::EMPTY
            || other.0.strip_prefix(self.0).is_some_and(|rest| rest.starts_with('.'))
    }

    // lsp.go:316
    pub const SOURCE_FIX_ALL_TS: CodeActionKind = CodeActionKind("source.fixAll.ts");
    pub const SOURCE_ORGANIZE_IMPORTS_TS: CodeActionKind =
        CodeActionKind("source.organizeImports.ts");
    pub const SOURCE_REMOVE_UNUSED_IMPORTS_TS: CodeActionKind =
        CodeActionKind("source.removeUnusedImports.ts");
    pub const SOURCE_SORT_IMPORTS_TS: CodeActionKind = CodeActionKind("source.sortImports.ts");
}
