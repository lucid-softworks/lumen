use lumen_runtime::Runtime;

#[test]
fn blob_urls_have_independent_lifetimes() {
    Runtime::new()
        .eval_module(
            r#"
      import assert from 'node:assert';
      import { resolveObjectURL } from 'node:buffer';
      const blob = new Blob(['hello'], {type: 'text/plain'});
      const first = URL.createObjectURL(blob);
      const second = URL.createObjectURL(blob);
      assert(first.startsWith('blob:nodedata:'));
      assert.notStrictEqual(first, second);
      assert.throws(() => URL.createObjectURL({}));
      assert.strictEqual(await resolveObjectURL(first).text(), 'hello');
      const pending = fetch(first);
      URL.revokeObjectURL(first);
      URL.revokeObjectURL(first);
      assert.strictEqual(resolveObjectURL(first), undefined);
      const response = await pending;
      assert.strictEqual(response.headers.get('content-type'), 'text/plain');
      assert.strictEqual(response.headers.get('content-length'), '5');
      assert.strictEqual(await response.text(), 'hello');
      assert.strictEqual(await fetch(first).then(() => false, () => true), true);
      assert.strictEqual(await (await fetch(second + '#fragment')).text(), 'hello');
      URL.revokeObjectURL(second);
    "#,
            "blob-url.mjs",
        )
        .unwrap();
}
