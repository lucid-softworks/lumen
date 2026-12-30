use lumen_runtime::Runtime;

#[test]
fn url_setters_apply_valid_values_and_ignore_the_rest() {
    let source = r##"
        const check = (base, name, value, expected) => {
            const url = new URL(base);
            url[name] = value;
            if (url.href !== expected) throw Error(`${base} ${name}=${JSON.stringify(value)}: ${url.href}, expected ${expected}`);
        };
        const base = "http://a.b:81/p?q#h";

        check(base, "protocol", "https:", "https://a.b:81/p?q#h");
        check(base, "protocol", "WS", "ws://a.b:81/p?q#h");
        check("http://a:443/", "protocol", "https", "https://a/");
        check("mailto:a@b", "protocol", "foo", "foo:a@b");
        for (const value of ["foo", "file", "1x", "", "  https"]) check(base, "protocol", value, base);
        check("file:///x", "protocol", "http", "file:///x");

        check(base, "username", "a b:c/d@é%41'", "http://a%20b%3Ac%2Fd%40%C3%A9%41'@a.b:81/p?q#h");
        check(base, "password", "{}|^`", "http://:%7B%7D%7C%5E%60@a.b:81/p?q#h");
        check("https://u:p@a/", "username", "", "https://:p@a/");
        check("https://u:p@a/", "password", "", "https://u@a/");
        check("file:///x", "username", "u", "file:///x");
        check("mailto:a@b", "password", "p", "mailto:a@b");

        check(base, "port", "8a", "http://a.b:8/p?q#h");
        check(base, "port", 5, "http://a.b:5/p?q#h");
        check(base, "port", "080", "http://a.b/p?q#h");
        check(base, "port", "", "http://a.b/p?q#h");
        for (const value of ["99999", " 9", "-1", "x"]) check(base, "port", value, base);

        check(base, "host", "b:1", "http://b:1/p?q#h");
        check(base, "host", "b", "http://b:81/p?q#h");
        check(base, "host", "b:80", "http://b/p?q#h");
        check(base, "host", "[::1]:9", "http://[::1]:9/p?q#h");
        check(base, "host", "b:99999", "http://b:81/p?q#h");
        check(base, "host", "c:5/d?e", "http://c:5/p?q#h");
        check("foo:/p", "host", "b", "foo://b/p");
        for (const value of ["", ":5", "a b", "x@y", "[::1", "[::1]x"]) check(base, "host", value, base);
        check("file:///x", "host", "b:1", "file:///x");

        check(base, "hostname", "c/d", "http://c:81/p?q#h");
        check(base, "hostname", "b?x", "http://b:81/p?q#h");
        check("foo://h:1/p", "hostname", "b\\c", "foo://h:1/p");
        for (const value of ["", "b:1", "a b", "x@y"]) check(base, "hostname", value, base);

        check("https://domain.com:3000", "port", "\n\n\t\t", "https://domain.com:3000/");
        check("https://domain.com:3000", "port", "8080\n", "https://domain.com:8080/");
        check("https://domain.com:3000", "port", "80\t80", "https://domain.com:8080/");

        check("http://example.net", "search", " ", "http://example.net/?%20");
        check("http://example.net", "search", "? ", "http://example.net/?%20");
        check("http://example.net", "search", "\0", "http://example.net/?%00");
        check("http://example.net", "search", "a\tb\nc\rd", "http://example.net/?abcd");
        check("http://example.net", "search", "a#b", "http://example.net/?a%23b");
        check("a:/", "search", "a#b", "a:/?a%23b");
        check("a:/", "search", " ", "a:/?%20");
        check("a:/", "search", "'", "a:/?'");
        check("file:///c:/x", "search", "'", "file:///c:/x?%27");
        check("http://example.net?a=1#h", "search", "", "http://example.net/#h");
        check("http://example.net?a=1", "search", "?", "http://example.net/?");

        check("http://example.net", "hash", "\0", "http://example.net/#%00");
        check("http://example.net", "hash", " ", "http://example.net/#%20");
        check("http://example.net", "hash", " x ", "http://example.net/#%20x%20");
        check("http://example.net", "hash", "a\tb\nc\rd", "http://example.net/#abcd");
        check("http://example.net#a", "hash", "", "http://example.net/");
        check("http://example.net#a", "hash", "#", "http://example.net/#");
    "##;
    Runtime::new()
        .eval_module(source, "url_setters.mjs")
        .unwrap();
}
