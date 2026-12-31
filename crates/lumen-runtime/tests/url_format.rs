use lumen_runtime::{Completion, Runtime};

fn run(source: &str) {
    match Runtime::new().eval(source).expect("source parses") {
        Completion::Value(_) => {}
        Completion::Throw { name, message } => panic!("uncaught {name}: {message}"),
    }
}

#[test]
fn format_adds_the_separators_an_object_leaves_out() {
    run(r##"
      const assert = require("node:assert");
      const url = require("node:url");
      const cases = [
        [{ protocol: "http", host: "a.com", pathname: "x" }, "http://a.com/x"],
        [{ protocol: "http:", hostname: "a.com", port: 80, pathname: "/x" }, "http://a.com:80/x"],
        [{ protocol: "http", hostname: "::1", port: 80 }, "http://[::1]:80"],
        [{ protocol: "http", host: "a.com", query: { a: 1, b: ["x y", 2] } }, "http://a.com?a=1&b=x%20y&b=2"],
        [{ protocol: "http", host: "a.com", search: "a=1#b", query: { c: 2 }, hash: "h" }, "http://a.com?a=1%23b#h"],
        [{ protocol: "http", auth: "u:p@/x", host: "a.com" }, "http://u:p%40%2Fx@a.com"],
        [{ protocol: "mailto", pathname: "a@b.com" }, "mailto:a@b.com"],
        [{ protocol: "mailto", auth: "a", host: "b.com" }, "mailto:a@b.com"],
        [{ protocol: "file", pathname: "/a/b" }, "file:///a/b"],
        [{ protocol: "foo", host: "a", pathname: "/b", slashes: true }, "foo://a/b"],
        [{ slashes: true, host: "a.com", pathname: "x" }, "//a.com/x"],
        [{ pathname: "/a?b#c", query: {} }, "/a%3Fb%23c"],
        [{ auth: "u" }, ""],
      ];
      for (const [object, expected] of cases) {
        assert.strictEqual(url.format(object), expected, JSON.stringify(object));
      }
      for (const text of ["http://u:p%40@h.com/x?y#z", "http://[::1]:3/", "/p?q", "mailto:a@b.com"]) {
        assert.strictEqual(url.format(url.parse(text)), text);
        assert.strictEqual(url.format(url.parse(text, true)).split("?")[0], text.split("?")[0]);
      }
      assert.strictEqual(url.parse("http://u:p%40@h.com/").auth, "u:p@");
      for (const value of [undefined, null, 1, () => {}]) {
        assert.throws(() => url.format(value), { code: "ERR_INVALID_ARG_TYPE" });
      }
    "##);
}

#[test]
fn format_normalizes_legacy_url_strings() {
    run(r##"
      const assert = require("node:assert");
      const url = require("node:url");
      for (const [input, expected] of [
        ["a b", "a%20b"],
        ["http://example.com", "http://example.com/"],
        ["http://a b/c", "http://a/%20b/c"],
        ["http://exa\tmple.com/a", "http://example.com/a"],
        ["http://u s@example.com/a", "http://u%20s@example.com/a"],
        [" HTTP://EXAMPLE.com/a b?q=c d#e f ", "http://example.com/a%20b?q=c%20d#e%20f"],
        ["http://a.com\\b", "http://a.com/b"],
        ["a\\b?x\\y#z\\w", "a/b?x%5Cy#z%5Cw"],
        ["https://u:p@EXAMPLE.com:00443/a%20b", "https://u:p@example.com:00443/a%20b"],
        ["http://[::1]:80?x", "http://[::1]:80/?x"],
        ["//EXAMPLE.com/a b", "//EXAMPLE.com/a%20b"],
        ["javascript:alert(1 2)", "javascript:alert(1 2)"],
      ]) {
        assert.strictEqual(url.format(input), expected, input);
        assert.strictEqual(url.format(url.parse(input)), expected, input);
      }
      assert.strictEqual(url.parse("http://a b/c").hostname, "a");
      assert.strictEqual(url.parse("http://exa\tmple.com/a").hostname, "example.com");
      const userinfo = url.parse("http://u s@example.com/a");
      assert.strictEqual(userinfo.hostname, "example.com");
      assert.strictEqual(userinfo.auth, "u s");
    "##);
}

#[test]
fn format_applies_options_to_url_objects() {
    run(r##"
      const assert = require("node:assert");
      const url = require("node:url");
      const input = new URL("http://u:p@xn--g6w251d.com:81/a?b#c");
      const cases = [
        [undefined, "http://u:p@xn--g6w251d.com:81/a?b#c"],
        [{}, "http://u:p@xn--g6w251d.com:81/a?b#c"],
        [{ fragment: false }, "http://u:p@xn--g6w251d.com:81/a?b"],
        [{ search: false }, "http://u:p@xn--g6w251d.com:81/a#c"],
        [{ auth: false }, "http://xn--g6w251d.com:81/a?b#c"],
        [{ unicode: true }, "http://u:p@測試.com:81/a?b#c"],
        [{ unicode: true, auth: false, search: false, fragment: false }, "http://測試.com:81/a"],
      ];
      for (const [options, expected] of cases) {
        assert.strictEqual(url.format(input, options), expected);
      }
      assert.strictEqual(input.href, "http://u:p@xn--g6w251d.com:81/a?b#c");
      assert.strictEqual(url.format(new URL("mailto:a@b?x#y"), { auth: false }), "mailto:a@b?x#y");
      assert.throws(() => url.format(input, 1), { code: "ERR_INVALID_ARG_TYPE" });
    "##);
}

#[test]
fn parse_reads_a_host_without_slashes_for_non_slashed_protocols() {
    run(r##"
      const assert = require("node:assert");
      const { parse } = require("node:url");
      for (const [input, auth, host, pathname, path] of [
        ["mailto:a@b.c", "a", "b.c", null, null],
        ["mailto:A@EXAMPLE.com?subject=Hi", "A", "example.com", null, "?subject=Hi"],
        ["foo:bar/x", null, "bar", "/x", "/x"],
        ["foo:User%20Name@HOST:81/x?q#frag", "User Name", "host:81", "/x", "/x?q"],
        ["foo:/x", null, "", "/x", "/x"],
        ["foo:[::1]?q", null, "[::1]", "/", "/?q"],
        ["foo:bar%20baz", null, "bar", "%20baz", "%20baz"],
        ["foo:bar;param/x", null, "bar", ";param/x", ";param/x"],
        ["http:example.com/x", null, null, "example.com/x", "example.com/x"],
        ["javascript://host/path", null, null, "//host/path", "//host/path"],
      ]) {
        const url = parse(input);
        assert.deepStrictEqual([url.auth, url.host, url.pathname, url.path, url.slashes],
          [auth, host, pathname, path, null], input);
      }
    "##);
}

#[test]
fn parse_returns_the_normalized_href() {
    run(r##"
      const assert = require("node:assert");
      const url = require("node:url");
      for (const [input, expected] of [
        ["HTTP://EXAMPLE.com", "http://example.com/"],
        ["http://x.y?z", "http://x.y/?z"],
        ["http://x/\\y", "http://x//y"],
        ["  http://a/b c#d e ", "http://a/b%20c#d%20e"],
        ["http://u:p s@h/", "http://u:p%20s@h/"],
        ["http://a@b@c/", "http://a%40b@c/"],
        ["http://@h/", "http://h/"],
        ["http://ex.com:/a", "http://ex.com/a"],
        ["http://[FE80::1]:80/", "http://[fe80::1]:80/"],
        ["http://é.com/", "http://xn--9ca.com/"],
        ["file:/a", "file:///a"],
        ["/a?x#y#z", "/a?x#y#z"],
        ["a b", "a%20b"],
        ["mailto:a@b.com", "mailto:a@b.com"],
        ["javascript:alert(1 2)", "javascript:alert(1 2)"],
        ["  ", ""],
        ["", ""],
      ]) {
        assert.strictEqual(url.parse(input).href, expected, input);
        assert.strictEqual(url.parse(input, true).href, expected, input);
      }
      assert.strictEqual(url.parse("//EXAMPLE.com/a b").href, "//EXAMPLE.com/a%20b");
      assert.strictEqual(url.parse("//EXAMPLE.com/a b", false, true).href, "//example.com/a%20b");
      assert.strictEqual(url.resolveObject("http://a.com/b", "/c d").href, "http://a.com/c%20d");
    "##);
}
