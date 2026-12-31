//! Slashes in URL paths: empty segments are kept, extra slashes before a host are skipped, and the
//! `pathname` setter only ever changes the path.

use lumen_runtime::Runtime;

fn run(source: &str) {
    let mut runtime = Runtime::new();
    runtime
        .eval_module(source, "url-path-segments.mjs")
        .unwrap_or_else(|error| panic!("{error:?}"));
}

#[test]
fn empty_path_segments_are_kept() {
    run(r#"
        import assert from "node:assert";
        assert.strictEqual(new URL("http://x.com//a//b//?q#f").href, "http://x.com//a//b//?q#f");
        assert.strictEqual(new URL("c//d", "http://x.com/a//b").href, "http://x.com/a//c//d");
        assert.strictEqual(new URL("http://x.com/a//../b").pathname, "/a/b");
        assert.strictEqual(new URL("http://x.com/a/b/..").pathname, "/a/");

        const file = new URL("file:///");
        file.pathname = "//foo";
        assert.strictEqual(file.href, "file:////foo");
        assert.strictEqual(file.pathname, "//foo");
    "#);
}

#[test]
fn extra_slashes_before_a_host_are_skipped() {
    run(r#"
        import assert from "node:assert";
        assert.strictEqual(new URL("///test", "http://example.org").href, "http://test/");
        assert.strictEqual(new URL("////test/a", "https://example.org/x").href, "https://test/a");
        assert.strictEqual(new URL("http:///test").href, "http://test/");
        assert.throws(() => new URL("///", "http://example.org"), TypeError);
        // `file:` URLs may have an empty host, so there the slashes belong to the path.
        assert.strictEqual(new URL("///test", "file:///a").href, "file:///test");
    "#);
}

#[test]
fn pathname_setter_only_changes_the_path() {
    run(r#"
        import assert from "node:assert";
        const set = (href, value) => {
            const url = new URL(href);
            url.pathname = value;
            return url.href;
        };
        assert.strictEqual(set("https://x.com/a?q#f", "foo"), "https://x.com/foo?q#f");
        assert.strictEqual(set("https://x.com:8080/a", "foo"), "https://x.com:8080/foo");
        assert.strictEqual(set("https://x.com/a", "@evil.com"), "https://x.com/@evil.com");
        assert.strictEqual(set("https://x.com/a?q", "b?c#d"), "https://x.com/b%3Fc%23d?q");
        assert.strictEqual(set("https://x.com/a?q", ""), "https://x.com/?q");
        assert.strictEqual(set("https://x.com/a", "/b/../c//d"), "https://x.com/c//d");
        assert.strictEqual(set("https://x.com/a", "a "), "https://x.com/a%20");
        assert.strictEqual(set("https://x.com/a?q", "a "), "https://x.com/a%20?q");
        assert.strictEqual(set("https://x.com/a", " a b"), "https://x.com/%20a%20b");
        assert.strictEqual(set("https://x.com/a", "%20 %zz"), "https://x.com/%20%20%zz");
        assert.strictEqual(set("https://x.com/a", "a\u0001\u007f\u0085"), "https://x.com/a%01%7F%C2%85");
        assert.strictEqual(set("https://x.com/a", "é\ud800%C3 "), "https://x.com/%C3%A9%EF%BF%BD%C3%20");
        assert.strictEqual(set("https://x/a?q", "a^b%5E"), "https://x/a%5Eb%5E?q");
        // Of all printable ASCII, only the URL Standard's path percent-encode set is encoded.
        for (let code = 33; code < 127; code++) {
            const char = String.fromCharCode(code);
            const encoded = '\x22#<>?^`{}'.includes(char) ? `%${code.toString(16).toUpperCase()}` : char;
            assert.strictEqual(set("foo://h/a", `a${char}z`), `foo://h/a${encoded}z`);
        }
        assert.strictEqual(set("https://x.com/a", "\\\\evil.com\\..\\b"), "https://x.com//b");
        assert.strictEqual(set("foo://h/a", "b\\c"), "foo://h/b\\c");
        assert.strictEqual(set("https://x.com/a", undefined), "https://x.com/undefined");
        assert.strictEqual(set("https://x.com/a", null), "https://x.com/null");
        assert.strictEqual(set("mailto:a@b.c", "/d"), "mailto:a@b.c");

        const url = new URL("https://x.com/a");
        Object.getOwnPropertyDescriptor(URL.prototype, "pathname").set.call(url);
        assert.strictEqual(url.pathname, "/undefined");
    "#);
}

#[test]
fn empty_and_absent_authority_survive_url_updates() {
    run(r#"
        import assert from "node:assert/strict";
        for (const [input, expected] of [
            ["git:///dir/name", "git:///dir/next"],
            ["git:/dir/name", "git:/dir/next"],
            ["git:/.//dir/name", "git:/.//dir/next"],
            ["git:////dir/name", "git:////dir/next"],
        ]) {
            const u = new URL("next", input);
            assert.equal(u.href, expected);
            u.searchParams.set("x", "1");
            u.hash = "end";
            assert.equal(u.href, expected + "?x=1#end");
        }
        const u = new URL("git:/path");
        u.pathname = "//dir";
        assert.equal(u.href, "git:/.//dir");
        u.pathname = "";
        assert.equal(u.href, "git:/");
        u.hostname = "";
        assert.equal(u.href, "git:///");
        u.pathname = "";
        assert.equal(u.href, "git://");
        u.port = "80";
        assert.equal(u.href, "git://");
        u.pathname = "/new";
        assert.equal(u.href, "git:///new");
        const opaque = new URL("git:text");
        opaque.hostname = "host";
        opaque.pathname = "/new";
        assert.equal(opaque.href, "git:text");
    "#);
}
