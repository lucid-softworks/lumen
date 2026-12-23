use lumen_runtime::Runtime;

#[test]
fn tee_waits_for_both_branches_and_forwards_source_failure() {
    Runtime::new()
        .eval_module(
            r#"
        import assert from "node:assert";
        for (const first of [0, 1]) {
          const calls = [];
          const branches = new ReadableStream({
            cancel(r) { calls.push(r); return Promise.reject(Error("failed")); }
          }).tee();
          const pending = branches[first].cancel(first);
          await branches[first].cancel("duplicate");
          assert.strictEqual(calls.length, 0);
          const results = await Promise.allSettled([pending, branches[1-first].cancel(1-first)]);
          assert.strictEqual(JSON.stringify(calls), "[[0,1]]");
          assert.strictEqual(results.map(r => r.reason.message).join(), "failed,failed");
        }
        const [a,b] = new ReadableStream({
          pull(c) { c.enqueue(42); c.close(); }
        }).tee();
        const pending = a.cancel();
        const reader = b.getReader();
        assert.strictEqual((await reader.read()).value, 42);
        assert.ok((await reader.read()).done);
        await pending;
    "#,
            "tee.mjs",
        )
        .unwrap();
}
