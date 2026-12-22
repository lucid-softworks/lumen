use lumen_runtime::Runtime;

#[test]
fn pipe_to_closed() {
    Runtime::new()
        .eval_module(
            r#"
            for (const failed of [false, true]) {
                const marker = Error("sink");
                const dest = new WritableStream({start(c) { if (failed) c.error(marker); }});
                if (!failed) await dest.close();
                const src = new ReadableStream({start(c) {
                    for (const chunk of "abc") c.enqueue(chunk);
                    c.close();
                }});
                let reason;
                try { await src.pipeTo(dest, {preventCancel: true}); } catch (e) { reason = e; }
                if (failed ? reason !== marker : !(reason instanceof TypeError)) throw Error("reason");
                if (src.locked || dest.locked) throw Error("lock leaked");
                let rest = "";
                const reader = src.getReader();
                for (;;) {
                    const item = await reader.read();
                    if (item.done) break;
                    rest += item.value;
                }
                if (rest !== "abc") throw Error("consumed " + rest);
            }
            let canceled;
            const source = new ReadableStream({cancel(reason) { canceled = reason; }});
            const sink = new WritableStream();
            await sink.close();
            const error = await source.pipeTo(sink).catch(e => e);
            if (!(error instanceof TypeError) || canceled !== error) throw Error("cancel reason");
            "#,
            "pipe_to_closed.mjs",
        )
        .unwrap();
}
