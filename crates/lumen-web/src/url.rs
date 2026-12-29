//! Native view of a WHATWG URL. `lucid-url` parses, resolves and serializes; this module splits the
//! result into the owned components that the JS glue and the network clients read.

use lucid_url::UrlAggregator;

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
    pub query: String, // includes leading '?' when present, even if nothing follows it
    pub fragment: String, // includes leading '#' when present, even if nothing follows it
    href: String,
    origin: String,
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
        self.href.clone()
    }

    /// The serialized origin, `null` when it is opaque.
    pub fn origin(&self) -> String {
        self.origin.clone()
    }
}

/// `input` parsed on its own, or resolved against `base` when relative.
pub(crate) fn parse(input: &str, base: Option<&str>) -> Result<Url, String> {
    let base = base
        .map(|base| UrlAggregator::parse(base).map_err(|_| format!("invalid base URL '{base}'")))
        .transpose()?;
    let url = match &base {
        Some(base) => UrlAggregator::parse_with_base(input, base),
        None => UrlAggregator::parse(input),
    }
    .map_err(|_| format!("invalid URL '{input}'"))?;

    // The getters report an empty query or fragment as absent, but the serialization keeps its
    // delimiter, so split them from the href.
    let href = url.get_href();
    let (rest, fragment) = href.split_at(href.find('#').unwrap_or(href.len()));
    let query = &rest[rest.find('?').unwrap_or(rest.len())..];
    Ok(Url {
        scheme: url.get_protocol().trim_end_matches(':').to_owned(),
        username: url.get_username().to_owned(),
        password: url.get_password().to_owned(),
        host: url.get_hostname().to_owned(),
        has_authority: url.has_hostname(),
        port: url.get_port().parse().ok(),
        path: url.get_pathname().to_owned(),
        query: query.to_owned(),
        fragment: fragment.to_owned(),
        href: href.to_owned(),
        origin: url.get_origin(),
    })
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
    }

    #[test]
    fn internationalized_hosts() {
        for (input, host) in [
            ("https://bücher.example/", "xn--bcher-kva.example"),
            ("https://b%C3%BCcher.example/", "xn--bcher-kva.example"),
            ("https://faß.example/", "xn--fa-hia.example"),
            ("https://日本語。ＪＰ/", "xn--wgv71a119e.jp"),
            ("http://１２７.０.０.１/", "127.0.0.1"),
        ] {
            assert_eq!(p(input).host, host, "{input}");
        }
        // Mapping must not produce a different host, port or path.
        for input in [
            "http://a＠b/",
            "http://a／b/",
            "http://a：80/",
            "http://a％b/",
        ] {
            assert!(parse(input, None).is_err(), "{input}");
        }
    }

    #[test]
    fn file_urls() {
        for (input, base, expected) in [
            ("file:///a b/é", None, "file:///a%20b/%C3%A9"),
            ("file:///a/%2e%2E/b", None, "file:///b"),
            ("file:c:\\foo\\bar", None, "file:///c:/foo/bar"),
            ("file://localhost/x", None, "file:///x"),
            ("file://SERVER/x", None, "file://server/x"),
            ("..", Some("file:///C:/a"), "file:///C:/"),
            ("/D:/x", Some("file:///C:/a"), "file:///D:/x"),
            ("/x", Some("file:///C:/a"), "file:///C:/x"),
        ] {
            assert_eq!(parse(input, base).unwrap().href(), expected, "{input}");
        }
    }

    #[test]
    fn opaque_origins() {
        for (input, origin) in [
            ("https://a.example:8443/x", "https://a.example:8443"),
            ("blob:https://a.example/id", "https://a.example"),
            ("file:///x", "null"),
            ("data:text/plain,x", "null"),
            ("custom://a.example/", "null"),
        ] {
            assert_eq!(p(input).origin(), origin, "{input}");
        }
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
