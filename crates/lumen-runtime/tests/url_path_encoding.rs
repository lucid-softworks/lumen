//! Characters that a URL path cannot hold are percent-encoded, in the URL and in the request sent.

use lumen_runtime::Runtime;

fn run(source: &str) {
    let mut runtime = Runtime::new();
    runtime
        .eval_module(source, "url-path-encoding.mjs")
        .unwrap_or_else(|error| panic!("{error:?}"));
}

#[test]
fn url_encodes_the_path() {
    run(r#"
        import assert from "node:assert";
        assert.strictEqual(new URL("https://example.org/a^b").href, "https://example.org/a%5Eb");
        assert.strictEqual(new URL("c d", "https://example.org/é/").pathname, "/%C3%A9/c%20d");
        const set = new URL("https://example.org/");
        set.pathname = "/a^b";
        assert.strictEqual(set.href, new URL("https://example.org/a^b").href);
        for (const url of [
            new URL("https://example.org/a/.\t./b"),
            new URL(".\t./b", "https://example.org/a/"),
        ]) {
            assert.strictEqual(url.pathname, "/b");
            assert.strictEqual(new URL(url.href).href, url.href);
        }
        assert.strictEqual(new URL("https://example.org/%5e%zz").pathname, "/%5e%zz");
    "#);
}

#[test]
fn file_paths_with_tabs_and_newlines_round_trip() {
    run(r#"
        import assert from "node:assert";
        import { pathToFileURL, fileURLToPath } from "node:url";
        for (const path of ["/tmp/a\tb", "/tmp/a\rb", "/tmp/a\nb"]) {
            assert.strictEqual(fileURLToPath(pathToFileURL(path)), path);
        }
    "#);
}

#[test]
fn fetch_requests_the_encoded_path() {
    run(r#"
        import assert from "node:assert";
        import { createServer } from "node:http";
        const server = createServer((request, response) => response.end(request.url));
        await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
        try {
            const response = await fetch(`http://127.0.0.1:${server.address().port}/a b/é^?q=1`);
            assert.strictEqual(await response.text(), "/a%20b/%C3%A9%5E?q=1");
        } finally {
            server.close();
        }
    "#);
}
