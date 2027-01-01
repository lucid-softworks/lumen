use lumen_runtime::{Completion, Runtime};

#[test]
fn url_resolve_keeps_relative_sources_relative() {
    let source = r##"
        const assert = require("node:assert");
        const url = require("node:url");
        const cases = [
          ["/a/b", "c", "/a/c"],
          ["/a/b", "../../../c", "/c"],
          ["/a/b", "?y", "/a/b?y"],
          ["/a/b", "..", "/"],
          ["a/b", "c", "a/c"],
          ["a", "../../c", "../../c"],
          ["../x/y", "z", "../x/z"],
          ["/one/two/three", "http://h.com/x", "http://h.com/x"],
          ["//h/p", "c", "//h/c"],
          ["http://h.com", "c", "http://h.com/c"],
          ["http://h.com/a/b/c?q#f", "", "http://h.com/a/b/c?q"],
          ["http://h.com/a/b/c?q#f", "#s", "http://h.com/a/b/c?q#s"],
          ["http://h.com/a/b/c?q#f", "./d/../e/.", "http://h.com/a/b/e/"],
          ["http://h/a/../b", "#x", "http://h/b#x"],
          ["http://h/a/../b/./c?q#f", "#x", "http://h/b/c?q#x"],
          ["http://h/a/../b", "?y", "http://h/a/../b?y"],
          ["../x/./y", "#s", "../x/y#s"],
          ["?q", "#s", "?q#s"],
          ["http://u:p@h.com:8/a/", "c", "http://u:p@h.com:8/a/c"],
          ["http://u:p@h.com:8/a/", "//z/x", "http://z/x"],
          ["https://h/a", "http:g/x", "http://g/x"],
          ["file:///a/b", "../c", "file:///c"],
          ["mailto:a@b", "c@d", "mailto:c@d"],
          ["mailto:a@b", "d", "mailto:a@d"],
          ["mailto:a@b", "?subject=hi", "mailto:a@b?subject=hi"],
          ["foo://h/a/b", "/c", "foo:///c"],
          ["foo://h/a/b", "../../../c", "foo://c"],
        ];
        for (const [from, to, expected] of cases) {
          assert.strictEqual(url.resolve(from, to), expected, `${from} + ${to}`);
        }

        const { href, host, path, search, hash } = url.resolveObject("http://a/b?c", "d#e");
        assert.deepStrictEqual([href, host, path, search, hash], ["http://a/d#e", "a", "/d", null, "#e"]);
        assert.strictEqual(url.resolveObject("", "x"), "x");

        for (const [target, auth] of [["c@d", "c"], ["d", "a"]]) {
            const mail = url.resolveObject("mailto:a@b", target);
            assert.deepStrictEqual([mail.auth, mail.host, mail.hostname, mail.pathname, mail.path],
                [auth, "d", "d", null, null]);
        }

        const normalized = url.resolveObject("http://h/a/../b", "#x");
        assert.deepStrictEqual([normalized.pathname, normalized.path, normalized.href], ["/b", "/b", "http://h/b#x"]);
    "##;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}
