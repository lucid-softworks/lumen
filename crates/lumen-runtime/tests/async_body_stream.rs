use lumen_runtime::Runtime;

#[test]
fn response_reads_async_decompression_stream() {
    Runtime::new()
        .eval_module(
            r#"
            // zlib-wrapped deflate for the five bytes of "hello".
            const compressed = Uint8Array.of(120, 156, 203, 72, 205, 201, 201, 7, 0, 6, 44, 2, 21);
            const stream = new Blob([compressed]).stream().pipeThrough(new DecompressionStream("deflate"));
            const response = new Response(stream);
            const text = new TextDecoder().decode(await response.arrayBuffer());
            if (text !== "hello") throw Error("wrong decompressed bytes: " + text);
            "#,
            "response_reads_async_decompression_stream.mjs",
        )
        .unwrap();
}

#[test]
fn body_read_waits_for_chunks_and_propagates_stream_errors() {
    Runtime::new()
        .eval_module(
            r#"
            for (const wrap of [
                (body) => new Response(body),
                (body) => new Request("http://localhost/", { method: "POST", duplex: "half", body }),
            ]) {
                let controller;
                const stream = new ReadableStream({ start(c) { controller = c; } });
                const body = wrap(stream);
                Object.defineProperty(body, "body", {
                    get() { throw Error("public body getter was called"); },
                });
                const held = stream.getReader();
                const lockedError = await body.text().catch(e => e);
                if (!(lockedError instanceof TypeError) || body.bodyUsed) throw Error("locked body became consumed");
                held.releaseLock();
                const result = body.text();
                if (!body.bodyUsed || !stream.locked) throw Error("reader was not acquired");
                controller.enqueue(Uint8Array.of(65));
                await Promise.resolve();
                controller.enqueue(Uint8Array.of(66));
                controller.close();
                if (await result !== "AB") throw Error("lost or reordered a chunk");
                if (!(await body.text().catch(e => e) instanceof TypeError)) throw Error("body was reusable");

                const failed = wrap(new ReadableStream({ start(c) { controller = c; } })).text();
                const reason = new Error("source failed");
                controller.enqueue(Uint8Array.of(67));
                controller.error(reason);
                if (await failed.catch(e => e) !== reason) throw Error("lost source error");
            }
            "#,
            "async_body_reads.mjs",
        )
        .unwrap();
}
