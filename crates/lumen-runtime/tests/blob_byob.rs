use lumen_runtime::Runtime;

#[test]
fn blob_and_buffered_response_bodies_accept_byob_readers() {
    Runtime::new()
        .eval_module(
            r#"
            const blob = new Blob(["abc"]);
            for (const [source, stream, expected] of [
                ["blob", blob.stream(), "abc"],
                ["blob again", blob.stream(), "abc"],
                ["empty blob", new Blob().stream(), ""],
                ["response", new Response("abc").body, "abc"],
                ["empty response", new Response("").body, ""],
            ]) {
                const reader = stream.getReader({ mode: "byob" });
                let got = "";
                for (;;) {
                    const { value, done } = await reader.read(new Uint8Array(2));
                    if (done) {
                        if (value.byteLength !== 0) throw Error(source + ": EOF had bytes");
                        break;
                    }
                    if (value.byteLength < 1 || value.byteLength > 2) throw Error(source + ": invalid read size");
                    got += new TextDecoder().decode(value);
                }
                if (got !== expected) throw Error(source + ": wrong bytes " + got);
                await reader.closed;
            }
            if (await blob.text() !== "abc") throw Error("Blob storage was detached");
            "#,
            "blob_byob.mjs",
        )
        .unwrap();
}
