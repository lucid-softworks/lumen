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
        const pending = canceled.cancel();
        const reader = kept.getReader();
        assert.strictEqual(await settle(reader.read(), reader.read(), reader.read(), reader.read()), "1,2,3,done");
        await pending;
    "#);
}

#[test]
fn concurrent_reads_all_reject_when_the_first_pull_fails() {
    run(r#"
        for (const fail of [() => { throw Error("failed"); }, () => Promise.reject(Error("failed"))]) {
            let calls = 0;
            const reader = new ReadableStream({
                pull(c) {
                    if (++calls === 1) return fail();
                    c.enqueue("unexpected");
                    c.close();
                },
            }, { highWaterMark: 0 }).getReader();
            assert.strictEqual(
                await settle(reader.read(), reader.read(), reader.closed),
                "failed,failed,failed",
            );
            assert.strictEqual(calls, 1);
        }
    "#);
}

#[test]
fn queued_reads_are_pulled_one_call_at_a_time() {
    run(r#"
        for (const type of [undefined, "bytes"]) {
            let calls = 0, active = 0, most = 0;
            const reader = new ReadableStream({
                type,
                async pull(c) {
                    most = Math.max(most, ++active);
                    await null;
                    const n = ++calls;
                    if (type) {
                        c.byobRequest.view[0] = n;
                        c.byobRequest.respond(1);
                    } else c.enqueue([n]);
                    await null;
                    active--;
                },
            }, { highWaterMark: 0 }).getReader(type && { mode: "byob" });
            const read = () => reader.read(new Uint8Array(4)).then(({ value }) => ({ value: value[0] }));
            assert.strictEqual(await settle(read(), read(), read()), "1,2,3");
            assert.deepStrictEqual([calls, most], [3, 1]);
        }

        // One pull that serves both reads leaves no demand for another.
        let pulls = 0;
        const both = new ReadableStream({
            async pull(c) { pulls++; await null; c.enqueue("a"); c.enqueue("b"); },
        }, { highWaterMark: 0 }).getReader();
        assert.strictEqual(await settle(both.read(), both.read()), "a,b");
        await new Promise((resolve) => setTimeout(resolve, 5));
        assert.strictEqual(pulls, 1);

        // A source that only enqueues later is not pulled again in a loop.
        let calls = 0, controller;
        const idle = new ReadableStream({ start(c) { controller = c; }, pull() { calls++; } }, { highWaterMark: 0 }).getReader();
        const first = settle(idle.read());
        await new Promise((resolve) => setTimeout(resolve, 5));
        assert.strictEqual(calls, 1);
        controller.enqueue("late");
        assert.strictEqual(await first, "late");
    "#);
}

#[test]
fn enqueue_invalidates_the_byob_request_it_fulfills() {
    run(r#"
        let calls = 0, active = 0, most = 0;
        const reader = new ReadableStream({
            type: "bytes",
            async pull(c) {
                most = Math.max(most, ++active);
                const request = c.byobRequest;
                c.enqueue(Uint8Array.of(7 + calls++));
                assert.strictEqual(request.view, null);
                await null;
                if (c.byobRequest) c.byobRequest.view[0] = 9;
                active--;
            },
        }, { highWaterMark: 0 }).getReader({ mode: "byob" });
        const reads = [reader.read(new Uint8Array(1)), reader.read(new Uint8Array(1))];
        const values = (await Promise.all(reads)).map(({ value }) => value);
        await new Promise((resolve) => setTimeout(resolve, 5));
        assert.deepStrictEqual(values.map((value) => value[0]), [7, 8]);
        assert.deepStrictEqual([calls, most], [2, 1]);
    "#);
}

#[test]
fn saved_byob_views_cannot_overwrite_delivered_bytes() {
    run(r#"
        for (const how of ["enqueue", "respond", "respondWithNewView"]) {
            let saved;
            const reader = new ReadableStream({
                type: "bytes",
                async pull(c) {
                    const request = c.byobRequest;
                    saved = request.view;
                    if (how === "enqueue") c.enqueue(Uint8Array.of(7));
                    else {
                        saved[0] = 7;
                        if (how === "respond") request.respond(1);
                        else request.respondWithNewView(saved.subarray(0, 1));
                    }
                    await Promise.resolve();
                    saved[0] = 9;
                },
            }).getReader({ mode: "byob" });
            const input = new Uint8Array(new ArrayBuffer(4), 1, 2);
            const pending = reader.read(input);
            assert.strictEqual(input.buffer.byteLength, 0);
            const { value } = await pending;
            await new Promise(resolve => setTimeout(resolve, 5));
            assert.strictEqual(saved.buffer.byteLength, 0);
            assert.strictEqual(value.byteOffset, 1);
            assert.strictEqual(value.byteLength, 1);
            assert.strictEqual(value[0], 7);
        }
    "#);
}
