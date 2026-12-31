use lumen_runtime::Runtime;

#[test]
fn pipe_abort() {
    Runtime::new()
        .eval_module(
            r#"
            const events = [];
            const ac = new AbortController();
            let controller;
            const src = new ReadableStream({
                start(c) { controller = c; },
                cancel(reason) { events.push("cancel " + reason); }
            });
            const dst = new WritableStream({
                write(value) { events.push("write " + value); },
                abort() { events.push("unexpected abort"); }
            });
            const pipe = src.pipeTo(dst, {signal:ac.signal, preventAbort:true});
            ac.signal.addEventListener("abort", () => controller.enqueue("late"));
            ac.abort("stop");
            const reason = await pipe.catch(e => e);
            if (reason !== "stop" || events.join(",") !== "write late,cancel stop")
                throw Error("abort order " + events);
            if (src.locked || dst.locked) throw Error("locks");

            for (const early of [false, true]) {
                const stop = new AbortController();
                const marker = Error("stop");
                let give, aborted;
                const source = new ReadableStream({start(c) { give = c; }});
                const sink = new WritableStream({abort(e) { aborted = e; }});
                if (early) stop.abort(marker);
                const pending = source.pipeTo(sink, {signal:stop.signal, preventCancel:true});
                if (!early) stop.abort(marker);
                if (await pending.catch(e => e) !== marker || aborted !== marker)
                    throw Error("lost abort reason");
                give.enqueue("kept");
                if ((await source.getReader().read()).value !== "kept" || sink.locked)
                    throw Error("preventCancel");
            }
            "#,
            "pipe_abort.mjs",
        )
        .unwrap();
}
