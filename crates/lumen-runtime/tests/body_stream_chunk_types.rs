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
            const disguised = Object.setPrototypeOf(new Uint16Array([65]), Uint8Array.prototype);
            const invalid = [disguised, "text", {}, 1, null, new Uint16Array([1]), new ArrayBuffer(1), new DataView(new ArrayBuffer(1))];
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

                // Own properties and a changed prototype do not alter the bytes of a real Uint8Array.
                const longer = Object.defineProperty(new Uint8Array([98]), "length", { value: 5 });
                const shorter = Object.defineProperty(new Uint8Array([99, 100]), "length", { value: 1 });
                const bare = Object.setPrototypeOf(new Uint8Array([0, 101]).subarray(1), null);
                for (const [expected, ...chunks] of [["bcde", longer, shorter, bare], ["b", longer], ["cd", shorter], ["e", bare]]) {
                    const bytes = await make(stream(...chunks)).text();
                    if (bytes !== expected) throw Error(`${bytes} !== ${expected}`);
                }
            }
            "#,
            "body_stream_chunk_types.mjs",
        )
        .unwrap();
}
