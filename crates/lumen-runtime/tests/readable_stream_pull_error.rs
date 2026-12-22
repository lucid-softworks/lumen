//! A `pull` that enqueues chunks and then fails: reads that already have a chunk keep it.

use lumen_runtime::Runtime;

fn run(source: &str) {
    let source = format!(
        r#"
        import assert from "node:assert";
        const failing = (fail) => {{
            let pulled = false;
            return new ReadableStream({{
                start(c) {{ c.enqueue("a"); }},
                pull(c) {{
                    if (pulled) return;
                    pulled = true;
                    c.enqueue("b");
                    c.enqueue("c");
                    return fail();
                }},
            }}, {{ highWaterMark: 0 }});
        }};
        const sources = [
            () => failing(() => {{ throw Error("failed"); }}),
            () => failing(() => Promise.reject(Error("failed"))),
        ];
        const settle = async (...reads) => (await Promise.allSettled(reads))
            .map((r) => r.status === "rejected" ? r.reason.message : r.value.done ? "done" : r.value.value)
            .join();
        {source}
        "#
    );
    Runtime::new()
        .eval_module(&source, "readable-stream-pull-error.mjs")
        .unwrap_or_else(|error| panic!("{error:?}"));
}

#[test]
fn tee_branches_keep_chunks_delivered_before_a_pull_error() {
    run(r#"
        for (const source of sources) {
            const one = source().tee()[0].getReader();
            assert.strictEqual(await settle(one.read(), one.read(), one.read()), "a,b,failed");

            const [x, y] = source().tee().map((branch) => branch.getReader());
            assert.strictEqual(
                await settle(x.read(), x.read(), x.read(), y.read(), y.read(), y.read()),
                "a,b,failed,a,b,failed",
            );
        }
    "#);
}

#[test]
fn reader_rejects_only_the_read_after_the_pull_error() {
    run(r#"
        for (const source of sources) {
            const reader = source().getReader();
            const closed = settle(reader.closed);
            assert.strictEqual(await settle(reader.read()), "a");
            assert.strictEqual(await settle(reader.read()), "b");
            assert.strictEqual(await settle(reader.read()), "failed");
            assert.strictEqual(await closed, "failed");
        }
    "#);
}

#[test]
fn tee_gives_every_chunk_to_both_branches() {
    run(r#"
        const count = () => {
            let n = 0;
            return new ReadableStream({ pull(c) { if (n++ < 3) c.enqueue(n); else c.close(); } });
        };
        const [x, y] = count().tee().map((branch) => branch.getReader());
        assert.strictEqual(await settle(x.read(), x.read(), x.read(), x.read()), "1,2,3,done");
        assert.strictEqual(await settle(y.read(), y.read(), y.read(), y.read()), "1,2,3,done");

        // Canceling one branch leaves the other readable.
        const [canceled, kept] = count().tee();
        await canceled.cancel();
        const reader = kept.getReader();
        assert.strictEqual(await settle(reader.read(), reader.read(), reader.read(), reader.read()), "1,2,3,done");
    "#);
}
