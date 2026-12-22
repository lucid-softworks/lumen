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
              const second = await reader.read(buf.subarray(3));
              const end = await reader.read(new Uint8Array(1));
              if (!request.bodyUsed || first.done || first.value.length !== 2 || second.value.length !== 1 ||
                  !end.done || end.value.length !== 0 || buf.join() !== "0,97,98,99,0") throw Error("BYOB");
              return new TextDecoder().decode(buf.subarray(1,4));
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
