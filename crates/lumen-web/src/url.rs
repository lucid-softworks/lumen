//! A pragmatic WHATWG-URL subset: absolute parsing, relative resolution, special-scheme
//! default ports, path normalization. Not yet implemented: IDNA/punycode hosts
//! (non-ASCII domains are rejected), file path percent-encoding (existing escapes pass
//! through untouched), and some file-URL Windows drive quirks.

/// Parsed components. `port` is `None` when absent or the scheme default.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Url {
    pub scheme: String,
    pub username: String,
    pub password: String,
    pub host: String,
    // An empty host (e.g. git:///a) is not the same as no host (git:/a).
    pub(super) has_authority: bool,
    pub port: Option<u16>,
    pub path: String,
    opaque_path: bool,
    pub query: String,    // includes leading '?' when non-empty
    pub fragment: String, // includes leading '#' when non-empty
}

fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        "ftp" => Some(21),
        _ => None,
    }
}

fn is_special(scheme: &str) -> bool {
    matches!(scheme, "http" | "https" | "ws" | "wss" | "ftp" | "file")
}

impl Url {
    /// The `Host` header value. `port` is already `None` for the scheme's default port.
    pub fn host_header(&self) -> String {
        match self.port {
            Some(port) => format!("{}:{port}", self.host),
            None => self.host.clone(),
        }
    }

    pub fn href(&self) -> String {
        let mut out = format!("{}:", self.scheme);
        if self.has_authority {
            out.push_str("//");
            if !self.username.is_empty() || !self.password.is_empty() {
                out.push_str(&self.username);
                if !self.password.is_empty() {
                    out.push(':');
                    out.push_str(&self.password);
                }
                out.push('@');
            }
            out.push_str(&self.host);
            if let Some(p) = self.port {
                out.push_str(&format!(":{p}"));
            }
        } else if self.path.starts_with("//") {
            // Keep the first path segment from being read back as an authority.
            out.push_str("/.");
        }
        out.push_str(&self.path);
        out.push_str(&self.query);
        out.push_str(&self.fragment);
        out
    }

    pub fn origin(&self) -> String {
        match self.port {
            Some(p) => format!("{}://{}:{}", self.scheme, self.host, p),
            None => format!("{}://{}", self.scheme, self.host),
        }
    }
}

// The URL parser trims leading and trailing C0 control or space, not Unicode whitespace.
fn trim_url_input(input: &str) -> &str {
    input.trim_matches(|c| c <= ' ')
}

/// `input` parsed on its own, or resolved against `base` when relative.
pub(crate) fn parse(input: &str, base: Option<&str>) -> Result<Url, String> {
    let input = trim_url_input(input);
    let base = base.map(trim_url_input);
    // Tabs and newlines are dropped anywhere in a URL, before `.` and `..` are recognised.
    let strip = |s: &str| s.replace(['\t', '\n', '\r'], "");
    let mut url = parse_trimmed(&strip(input), base.map(strip).as_deref())?;
    if url.scheme == "file" {
        // `pathToFileURL` puts a path here as it is, and `fileURLToPath`, workers and the
        // module loader read it back the same way, so it stays unescaped and complete.
        url = match parse_trimmed(input, base) {
            Ok(raw) if raw.scheme == "file" => raw,
            _ => url,
        };
        let bytes = url.path.as_bytes();
        if bytes.get(1).is_some_and(u8::is_ascii_alphabetic)
            && bytes.get(2) == Some(&b'|')
            && matches!(bytes.get(3), None | Some(b'/'))
        {
            url.path.replace_range(2..3, ":");
        }
        if url.host == "localhost" {
            url.host.clear();
        }
        return Ok(url);
    }
    url.username = encode_userinfo(url.username);
    url.password = encode_userinfo(url.password);
    url.path = encode_path(url.path, url.opaque_path);
    url.query = encode_suffix(&url.query, true, is_special(&url.scheme));
    url.fragment = encode_suffix(&url.fragment, false, false);
    Ok(url)
}

/// Serialize the query and fragment of a file import without changing its filesystem path.
pub fn serialize_file_url_suffix(suffix: &str) -> String {
    let suffix = suffix
        .trim_end_matches(|c| c <= ' ')
        .replace(['\t', '\n', '\r'], "");
    let (query, fragment) = suffix.split_at(suffix.find('#').unwrap_or(suffix.len()));
    let mut out = encode_suffix(query, true, true);
    out.push_str(&encode_suffix(fragment, false, false));
    out
}

fn encode_suffix(input: &str, query: bool, special: bool) -> String {
    let mut out = String::new();
    for byte in input.bytes() {
        if !(0x21..=0x7e).contains(&byte)
            || matches!(byte, b'"' | b'<' | b'>')
            || (!query && byte == b'`')
            || (special && byte == 39)
        {
            out.push_str(&format!("%{byte:02X}"));
        } else {
            out.push(byte as char);
        }
    }
    out
}

fn parse_trimmed(input: &str, base: Option<&str>) -> Result<Url, String> {
    // Special schemes treat backslashes as separators before the query.
    let explicit = split_scheme(input);
    let scheme = explicit
        .map(|(s, _)| s)
        .or_else(|| base?.split_once(':').map(|(s, _)| s))
        .unwrap_or_default()
        .to_ascii_lowercase();
    if is_special(&scheme) && scheme != "file" {
        let end = input.find(['?', '#']).unwrap_or(input.len());
        if input[..end].contains('\\') {
            return parse_trimmed(
                &format!("{}{}", input[..end].replace('\\', "/"), &input[end..]),
                base,
            );
        }
        if let Some((_, rest)) = explicit {
            if !rest.starts_with("//") {
                if let Some(base) = base {
                    if let Some(parsed) = try_parse_absolute(base)? {
                        if parsed.scheme == scheme {
                            return resolve(rest, parsed);
                        }
                    }
                }
                return parse_trimmed(
                    &format!("{scheme}://{}", rest.trim_start_matches('/')),
                    None,
                );
            }
        }
    }
    if let Some(url) = try_parse_absolute(input)? {
        return Ok(url);
    }
    let Some(base) = base else {
        return Err(format!(
            "invalid URL '{input}' (relative, and no base given)"
        ));
    };
    let base = try_parse_absolute(base)?.ok_or_else(|| format!("invalid base URL '{base}'"))?;
    resolve(input, base)
}

// A colon in the first path segment need not introduce a scheme. Relative references
// must use their base scheme when interpreting backslashes.
fn split_scheme(input: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = input.split_once(':')?;
    let mut bytes = scheme.bytes();
    if bytes.next()?.is_ascii_alphabetic()
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        Some((scheme, rest))
    } else {
        None
    }
}

/// `Some(url)` when input has a scheme, `None` when it's relative.
fn try_parse_absolute(input: &str) -> Result<Option<Url>, String> {
    let Some((scheme, rest)) = split_scheme(input) else {
        return Ok(None);
    };
    let scheme = scheme.to_ascii_lowercase();

    if let Some(rest) = rest.strip_prefix("//") {
        // A special URL other than `file:` cannot have an empty host, so any further slashes
        // before the authority are skipped: `http:///x/y` is `http://x/y`.
        let rest = if is_special(&scheme) && scheme != "file" {
            rest.trim_start_matches('/')
        } else {
            rest
        };
        let (authority_and_path, query, fragment) = split_query_fragment(rest);
        let (authority, path) = match authority_and_path.find('/') {
            Some(i) => (&authority_and_path[..i], &authority_and_path[i..]),
            None => (authority_and_path, ""),
        };
        let (userinfo, hostport) = match authority.rfind('@') {
            Some(i) => (&authority[..i], &authority[i + 1..]),
            None => ("", authority),
        };
        let (username, password) = match userinfo.find(':') {
            Some(i) => (&userinfo[..i], &userinfo[i + 1..]),
            None => (userinfo, ""),
        };
        let (host, port) = parse_hostport(hostport, &scheme)?;
        if host.is_empty() && (!authority.is_empty() || (is_special(&scheme) && scheme != "file")) {
            return Err(format!("invalid URL '{input}': missing host"));
        }
        let path = if path.is_empty() && is_special(&scheme) {
            "/".to_string()
        } else {
            normalize_path(path)
        };
        Ok(Some(Url {
            scheme,
            username: username.to_string(),
            password: password.to_string(),
            has_authority: true,
            host,
            port,
            path,
            opaque_path: false,
            query: query.to_string(),
            fragment: fragment.to_string(),
        }))
    } else if is_special(&scheme) {
        Err(format!("invalid URL '{input}': special scheme without //"))
    } else {
        let (path, query, fragment) = split_query_fragment(rest);
        let opaque_path = !path.starts_with('/');
        let mut path = if opaque_path {
            path.to_owned()
        } else {
            normalize_path(path)
        };
        // In an opaque path, only the space immediately before '?' or '#' is escaped.
        if opaque_path && path.ends_with(' ') && (!query.is_empty() || !fragment.is_empty()) {
            path.pop();
            path.push_str("%20");
        }
        Ok(Some(Url {
            scheme,
            username: String::new(),
            password: String::new(),
            host: String::new(),
            has_authority: false,
            port: None,
            path,
            opaque_path,
            query: query.to_string(),
            fragment: fragment.to_string(),
        }))
    }
}

// WHATWG IPv4 numbers allow hexadecimal and legacy octal spelling. A syntactically
// numeric last label commits the host to IPv4 even if conversion would overflow.
fn ipv4_digits(part: &str) -> (&str, u32) {
    if let Some(hex) = part.strip_prefix("0x") {
        (hex, 16)
    } else if part.len() > 1 && part.starts_with('0') {
        (&part[1..], 8)
    } else {
        (part, 10)
    }
}

fn special_host(raw: &str) -> Result<String, String> {
    let mut host = String::with_capacity(raw.len());
    let mut bytes = raw.bytes();
    while let Some(byte) = bytes.next() {
        let byte = if byte == b'%' {
            let mut hex = || {
                bytes
                    .next()
                    .and_then(|b| (b as char).to_digit(16))
                    .ok_or("invalid host escape")
            };
            (hex()? * 16 + hex()?) as u8
        } else {
            byte
        };
        if !byte.is_ascii_graphic() || b"#%/:<>?@[\\]^|".contains(&byte) {
            return Err("invalid special host".into());
        }
        host.push(byte.to_ascii_lowercase() as char);
    }
    let name = host.strip_suffix('.').unwrap_or(&host);
    let last = name.rsplit('.').next().unwrap_or("");
    let numeric = !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit());
    let hex = last
        .strip_prefix("0x")
        .is_some_and(|s| s.bytes().all(|b| b.is_ascii_hexdigit()));
    if !numeric && !hex {
        return Ok(host);
    }

    let mut parts = name.split('.').peekable();
    let mut address = 0u32;
    let mut shift = 24;
    while let Some(part) = parts.next() {
        if part.is_empty() {
            return Err("empty IPv4 component".into());
        }
        let (digits, radix) = ipv4_digits(part);
        if digits.starts_with('+') {
            return Err("invalid IPv4 component".into());
        }
        let number = if digits.is_empty() {
            0
        } else {
            u32::from_str_radix(digits, radix).map_err(|_| "invalid IPv4 component")?
        };
        if parts.peek().is_none() {
            // The last number fills all remaining octets.
            if number > (u32::MAX >> (24 - shift)) {
                return Err("IPv4 component overflow".into());
            }
            address |= number;
        } else {
            if number > 255 || shift == 0 {
                return Err("invalid IPv4 address".into());
            }
            address |= number << shift;
            shift -= 8;
        }
    }
    Ok(std::net::Ipv4Addr::from(address).to_string())
}

fn parse_hostport(hostport: &str, scheme: &str) -> Result<(String, Option<u16>), String> {
    // [v6::addr]:port — the bracket form is the only place ':' is part of a host.
    let (host, port_str) = if let Some(rest) = hostport.strip_prefix('[') {
        let Some(end) = rest.find(']') else {
            return Err(format!("invalid host '{hostport}'"));
        };
        let after = &rest[end + 1..];
        if !after.is_empty() && !after.starts_with(':') {
            return Err("invalid IPv6 suffix".into());
        }
        let port = after.strip_prefix(':').unwrap_or("");
        let addr = rest[..end]
            .parse::<std::net::Ipv6Addr>()
            .map_err(|_| "invalid IPv6 address")?;
        (format!("[{addr}]"), port)
    } else {
        let (host, port) = hostport.split_once(':').unwrap_or((hostport, ""));
        if host.contains([' ', '<', '>', '[', ']', '^', '|', '\0']) {
            return Err("invalid host".into());
        }
        let host = if is_special(scheme) {
            special_host(host)?
        } else {
            // In a non-special URL a backslash is not a path separator. Opaque hosts
            // preserve case and existing percent escapes, even malformed ones.
            if host.contains('\\') {
                return Err("invalid host".into());
            }
            percent_encode(host.to_owned(), |byte| !(0x20..=0x7e).contains(&byte))
        };
        (host, port)
    };
    let port = if port_str.is_empty() {
        None
    } else {
        let p: u16 = port_str
            .parse()
            .map_err(|_| format!("invalid port '{port_str}'"))?;
        (Some(p) != default_port(scheme)).then_some(p)
    };
    Ok((host, port))
}

fn split_query_fragment(s: &str) -> (&str, &str, &str) {
    let (before_frag, fragment) = match s.find('#') {
        Some(i) => (&s[..i], &s[i..]),
        None => (s, ""),
    };
    let (path, query) = match before_frag.find('?') {
        Some(i) => (&before_frag[..i], &before_frag[i..]),
        None => (before_frag, ""),
    };
    (path, query, fragment)
}

/// Resolve `.`/`..` segments. Empty segments are significant (`/a//b` is not `/a/b`), and a
/// trailing `.` or `..` leaves a trailing slash.
fn normalize_path(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    let mut out: Vec<&str> = Vec::new();
    let mut segments = path.strip_prefix('/').unwrap_or(path).split('/').peekable();
    while let Some(segment) = segments.next() {
        let last = segments.peek().is_none();
        match segment {
            "." | ".." => {
                if segment == ".." {
                    out.pop();
                }
                if last {
                    out.push("");
                }
            }
            s => out.push(s),
        }
    }
    format!("/{}", out.join("/"))
}

/// Opaque paths escape only C0 controls and bytes above ASCII '~'.
/// Hierarchical paths additionally escape punctuation from the path percent-encode set.
fn encode_path(path: String, opaque: bool) -> String {
    percent_encode(path, |byte| {
        if opaque {
            !(0x20..=0x7e).contains(&byte)
        } else {
            path_byte_needs_escape(byte)
        }
    })
}

fn path_byte_needs_escape(byte: u8) -> bool {
    !(0x21..=0x7e).contains(&byte)
        || matches!(
            byte,
            b'"' | b'#' | b'<' | b'>' | b'?' | b'^' | b'`' | b'{' | b'}'
        )
}

/// The URL Standard's userinfo percent-encode set extends the path set. The authority
/// has already been split at its last '@' and the first ':' within the credentials.
fn encode_userinfo(value: String) -> String {
    percent_encode(value, |byte| {
        path_byte_needs_escape(byte)
            || matches!(byte, b'/' | b':' | b';' | b'=' | b'@' | b'['..=b']' | b'|')
    })
}

fn percent_encode(value: String, needs_escape: impl Fn(u8) -> bool + Copy) -> String {
    if !value.bytes().any(needs_escape) {
        return value;
    }
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if needs_escape(byte) {
            out.push_str(&format!("%{byte:02X}"));
        } else {
            out.push(byte as char);
        }
    }
    out
}

/// Resolve a relative reference against an already-parsed base.
fn resolve(input: &str, base: Url) -> Result<Url, String> {
    // An opaque base has no directory or authority for a relative reference.
    // Only a fragment can replace the base's fragment without changing its path.
    if base.opaque_path && !input.starts_with('#') {
        return Err(format!(
            "invalid URL '{input}' (relative to an opaque base)"
        ));
    }
    if let Some(rest) = input.strip_prefix("//") {
        // Protocol-relative: keep the scheme, reparse the rest as authority.
        return try_parse_absolute(&format!("{}://{}", base.scheme, rest))?
            .ok_or_else(|| format!("invalid URL '//{rest}'"));
    }
    let (path_part, query, fragment) = split_query_fragment(input);
    let (path, query) = if path_part.is_empty() && query.is_empty() {
        // Fragment-only (or empty): keep base path AND query.
        (base.path.clone(), base.query.clone())
    } else if path_part.is_empty() {
        (base.path.clone(), query.to_string())
    } else if path_part.starts_with('/') {
        (normalize_path(path_part), query.to_string())
    } else {
        let dir = match base.path.rfind('/') {
            Some(i) => &base.path[..=i],
            None => "/",
        };
        (
            normalize_path(&format!("{dir}{path_part}")),
            query.to_string(),
        )
    };
    Ok(Url {
        path,
        query,
        fragment: fragment.to_string(),
        ..base
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Url {
        parse(s, None).unwrap()
    }

    #[test]
    fn special_references_and_drive_letters() {
        let base = Some("http://example.org/foo/bar");
        for (input, expected) in [
            ("http:foo.com", "http://example.org/foo/foo.com"),
            ("https://example.org/a b", "https://example.org/a%20b"),
            ("file:///C|/test", "file:///C:/test"),
            ("https:host/path", "https://host/path"),
            (
                r"foo\bar?q a#b c",
                "http://example.org/foo/foo/bar?q%20a#b%20c",
            ),
        ] {
            assert_eq!(parse(input, base).unwrap().href(), expected);
        }
        assert!(parse("http://[::1]extra", None).is_err());
    }

    #[test]
    fn numeric_special_hosts() {
        for host in [
            "192.0x00A80001",
            "0300.0250.1",
            "0xc0a80001",
            "192.168.0.1.",
            "%30%78%63%30%2e%30%32%35%30.01",
        ] {
            assert_eq!(p(&format!("http://{host}/")).href(), "http://192.168.0.1/");
        }
        for host in [
            "1.2.3.256",
            "1.2.3.4.5",
            "1..2",
            "1.09",
            "a.1",
            "0x100000000",
            "%2f",
            "%",
            "%4",
            "%gg",
            "%25",
            "1.16777216",
            "1.+1.2",
        ] {
            assert!(parse(&format!("https://{host}/"), None).is_err(), "{host}");
        }
        assert_eq!(p("git://0300.0250.1/").host, "0300.0250.1");
        assert_eq!(p("http://%41.test/").host, "a.test");
    }

    #[test]
    fn invalid_scheme_prefix_inherits_the_base_separator_rules() {
        let base = Some("http://example.org/foo/bar");
        for (reference, expected) in [
            (r":foo.com\", "http://example.org/foo/:foo.com/"),
            (r"1x:y\z", "http://example.org/foo/1x:y/z"),
            (r"a*:b\c?q\x#f\y", r"http://example.org/foo/a*:b/c?q\x#f\y"),
        ] {
            assert_eq!(parse(reference, base).unwrap().href(), expected);
            assert!(parse(reference, None).is_err());
        }
        // Non-special bases and valid explicit schemes retain literal backslashes.
        assert_eq!(
            parse(r"1x:y\z", Some("custom://h/a/b")).unwrap().href(),
            r"custom://h/a/1x:y\z"
        );
        assert_eq!(parse(r"x+1-.z:y\z", base).unwrap().href(), r"x+1-.z:y\z");
    }

    #[test]
    fn absolute_basics() {
        let u = p("HTTP://User:Pw@Example.COM:8080/a/b?q=1#frag");
        assert_eq!(u.scheme, "http");
        assert_eq!(u.username, "User");
        assert_eq!(u.password, "Pw");
        assert_eq!(u.host, "example.com");
        assert_eq!(u.port, Some(8080));
        assert_eq!(u.path, "/a/b");
        assert_eq!(u.query, "?q=1");
        assert_eq!(u.fragment, "#frag");
        assert_eq!(u.href(), "http://User:Pw@example.com:8080/a/b?q=1#frag");
    }

    #[test]
    fn default_port_dropped_and_path_added() {
        assert_eq!(p("http://x.com:80").href(), "http://x.com/");
        assert_eq!(p("https://x.com:443/a").href(), "https://x.com/a");
        assert_eq!(p("http://x.com:8080").port, Some(8080));
    }

    #[test]
    fn host_header_keeps_ports_that_are_not_the_scheme_default() {
        for (url, expected) in [
            ("http://x.com/", "x.com"),
            ("http://x.com:80/", "x.com"),
            ("http://x.com:443/", "x.com:443"),
            ("https://x.com/", "x.com"),
            ("https://x.com:443/", "x.com"),
            ("https://x.com:80/", "x.com:80"),
            ("ws://x.com:80/", "x.com"),
            ("wss://x.com:443/", "x.com"),
            ("wss://x.com:80/", "x.com:80"),
            ("https://[::1]:80/", "[::1]:80"),
        ] {
            assert_eq!(p(url).host_header(), expected, "{url}");
        }
    }

    #[test]
    fn path_normalization() {
        assert_eq!(p("http://x.com/a/b/../c/./d").path, "/a/c/d");
        assert_eq!(p("http://x.com/a/..").path, "/");
        assert_eq!(p("http://x.com/a/b/").path, "/a/b/");
        assert_eq!(p("http://x.com/a/b/..").path, "/a/");
        assert_eq!(p("http://x.com/a/.").path, "/a/");
    }

    #[test]
    fn paths_are_percent_encoded() {
        assert_eq!(
            p("http://x.com/a^b?c^d#e^f").href(),
            "http://x.com/a%5Eb?c^d#e^f"
        );
        assert_eq!(
            p("http://x.com/a \"<>`{}é/|~'[]").path,
            "/a%20%22%3C%3E%60%7B%7D%C3%A9/|~'[]"
        );
        assert_eq!(p("http://x.com/%5e%zz/a\t\nb\x01c").path, "/%5e%zz/ab%01c");
        assert_eq!(p("foo:/a^b").href(), "foo:/a%5Eb");
        assert_eq!(p("foo:a^b").href(), "foo:a^b");
        let resolved = parse("c^d", Some("http://x.com/a^b/")).unwrap();
        assert_eq!(resolved.path, "/a%5Eb/c%5Ed");
        let dotted = [
            p("https://example.org/a/.\t./b"),
            parse(".\t./b", Some("https://example.org/a/")).unwrap(),
        ];
        for url in dotted {
            assert_eq!(url.path, "/b");
            assert_eq!(p(&url.href()).href(), url.href());
        }
    }

    #[test]
    fn empty_path_segments_are_kept() {
        assert_eq!(p("http://x.com//a//b//").path, "//a//b//");
        assert_eq!(p("http://x.com/a//../b").path, "/a/b");
        assert_eq!(p("file:////a").href(), "file:////a");
        assert_eq!(p("foo:////a").href(), "foo:////a");
        assert_eq!(
            parse("c//d", Some("http://x.com/a//b")).unwrap().path,
            "/a//c//d"
        );
    }

    #[test]
    fn extra_slashes_before_a_special_host_are_skipped() {
        assert_eq!(p("http:///x.com/a").href(), "http://x.com/a");
        let base = Some("http://example.org/a/b");
        assert_eq!(parse("///y.com", base).unwrap().href(), "http://y.com/");
        assert_eq!(parse("////y.com/z", base).unwrap().href(), "http://y.com/z");
        assert!(parse("///", base).is_err());
        assert_eq!(
            parse("///a/b", Some("file:///x")).unwrap().href(),
            "file:///a/b"
        );
    }

    #[test]
    fn relative_resolution() {
        let base = Some("http://x.com/a/b/c?old#f");
        assert_eq!(parse("d", base).unwrap().href(), "http://x.com/a/b/d");
        assert_eq!(parse("../d", base).unwrap().href(), "http://x.com/a/d");
        assert_eq!(parse("/d", base).unwrap().href(), "http://x.com/d");
        assert_eq!(
            parse("?q=2", base).unwrap().href(),
            "http://x.com/a/b/c?q=2"
        );
        assert_eq!(
            parse("#g", base).unwrap().href(),
            "http://x.com/a/b/c?old#g"
        );
        assert_eq!(parse("//y.com/z", base).unwrap().href(), "http://y.com/z");
    }

    #[test]
    fn ipv6_and_errors() {
        let u = p("http://[::1]:9000/x");
        assert_eq!(u.host, "[::1]");
        assert_eq!(u.port, Some(9000));
        assert!(parse("http://", None).is_err());
        assert!(parse("nobase", None).is_err());
        assert!(parse("http://bücher.de/", None).is_err(), "IDNA flagged");
    }

    #[test]
    fn empty_authority_is_distinct_from_a_hostless_path() {
        for (input, expected, path) in [
            ("git://", "git://", ""),
            ("git:///demo", "git:///demo", "/demo"),
            ("git:/x/..//demo", "git:/.//demo", "//demo"),
            ("git:////demo", "git:////demo", "//demo"),
            ("git:x/../demo", "git:x/../demo", "x/../demo"),
        ] {
            let url = p(input);
            assert_eq!(url.href(), expected);
            assert_eq!(url.path, path);
            assert_eq!(p(expected), url);
        }
        for input in ["git://@/", "git://user@/", "git://:/", "git://:123/"] {
            assert!(parse(input, None).is_err(), "{input}");
        }
    }

    #[test]
    fn opaque_hosts_preserve_case_and_escape_c0_and_non_ascii() {
        for (input, expected) in [
            ("git://EXAMPLE.COM", "git://EXAMPLE.COM"),
            ("git://faß.例:123/x", "git://fa%C3%9F.%E4%BE%8B:123/x"),
            ("git://A\x01\x7f%Bf%zZ/", "git://A%01%7F%Bf%zZ/"),
            ("git://[0:0::AB]/", "git://[::ab]/"),
            ("https://EXAMPLE.COM/", "https://example.com/"),
        ] {
            assert_eq!(p(input).href(), expected);
            assert_eq!(p(expected).href(), expected);
        }
        assert!(parse(r"git://a\b/", None).is_err());
        assert!(parse("git://x\0z/", None).is_err());
        assert_eq!(
            parse("//München/x", Some("git://OLD/")).unwrap().href(),
            "git://M%C3%BCnchen/x"
        );
    }

    #[test]
    fn opaque_schemes() {
        let u = p("mailto:a@b.c");
        assert_eq!(u.scheme, "mailto");
        assert_eq!(u.path, "a@b.c");
        assert_eq!(u.href(), "mailto:a@b.c");
    }
}
