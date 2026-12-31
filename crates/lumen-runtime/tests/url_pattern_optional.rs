use lumen_runtime::Runtime;

#[test]
fn optional_port_and_path_segments_preserve_named_captures() {
    Runtime::new().eval_module(r#"
      import assert from 'node:assert';
      const pat = new URLPattern(':protocol://:domain(.*)::port?/:locale(de)?/:path(.*)?');
      const match = pat.exec('https://localhost:5173/de');
      assert.strictEqual(match.protocol.groups.protocol, 'https');
      assert.strictEqual(match.hostname.groups.domain, 'localhost');
      assert.strictEqual(match.port.groups.port, '5173');
      assert.strictEqual(match.pathname.groups.locale, 'de');
      assert.strictEqual(match.pathname.groups.path, undefined);
      const other = pat.exec('http://example.org/a/b');
      assert.strictEqual(other.port.groups.port, undefined);
      assert.strictEqual(other.pathname.groups.path, 'a/b');
      assert(new URLPattern('https://example.org:8080/foo?q=ok').test('https://example.org:8080/foo?q=ok'));
      assert(!new URLPattern('https://example.org/foo?q=ok').test('https://example.org/foo?q=bad'));
    "#, "pattern.mjs").unwrap();
}
