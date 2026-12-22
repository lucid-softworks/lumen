use lumen_runtime::Runtime;

#[test]
fn body_streams_accept_only_uint8array_chunks() {
    Runtime::new()
        .eval_module(
            r#"
            const stream = (...chunks) => new ReadableStream({
                start(controller) {
                    for (const chunk of chunks) controller.enqueue(chunk);
                    controller.close();
                },
            });
            const request = (body) => new Request("http://localhost/", { method: "POST", duplex: "half", body });
            const invalid = ["text", {}, 1, null, new Uint16Array([1]), new ArrayBuffer(1), new DataView(new ArrayBuffer(1))];
            for (const make of [request, (body) => new Response(body)]) {
                for (const chunk of invalid) {
                    for (const method of ["text", "arrayBuffer"]) {
                        // The invalid chunk is rejected after a valid one as well.
                        for (const chunks of [[chunk], [new Uint8Array([97]), chunk]]) {
                            const error = await make(stream(...chunks))[method]().then(() => null, (e) => e);
                            if (!(error instanceof TypeError)) throw Error(`${method} ${Object.prototype.toString.call(chunk)}: ${error}`);
                        }
                    }
                }
                const text = await make(stream(new Uint8Array([97]), Buffer.from("bc"))).text();
                if (text !== "abc") throw Error(text);
            }
            "#,
            "body_stream_chunk_types.mjs",
        )
        .unwrap();
}
