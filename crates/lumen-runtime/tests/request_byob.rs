use lumen_runtime::Runtime;

#[test]
fn request_byob() {
    Runtime::new()
        .eval_module(
            r#"
            async function read(request) {
              const reader = request.body.getReader({mode:"byob"});
              const buf = new Uint8Array(5);
              const first = await reader.read(buf.subarray(1,3));
              if (buf.byteLength !== 0 || first.done || first.value.length !== 2) throw Error("first read");
              // Each read transfers the entire buffer, including bytes outside the requested view.
              const second = await reader.read(new Uint8Array(first.value.buffer, 3));
              if (first.value.byteLength !== 0 || second.done || second.value.length !== 1) throw Error("second read");
              const bytes = new Uint8Array(second.value.buffer);
              const end = await reader.read(new Uint8Array(1));
              if (!request.bodyUsed || !end.done || end.value.length !== 0 ||
                  bytes.join() !== "0,97,98,99,0") throw Error("BYOB");
              return new TextDecoder().decode(bytes.subarray(1,4));
            }
            const request = new Request("http://localhost/", {method:"POST", body:"abc"});
            const clone = request.clone();
            if (await read(request) !== "abc" || await clone.text() !== "abc") throw Error("clone");
            const server = Bun.serve({port:0, hostname:"127.0.0.1", async fetch(req) {
              return new Response(await read(req));
            }});
            try {
              const response = await fetch(server.url.href, {method:"POST", body:"abc"});
              if (await response.text() !== "abc") throw Error("server");
            } finally { server.stop(true); }
            "#,
            "request_byob.mjs",
        )
        .unwrap();
}
