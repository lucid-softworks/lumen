use lumen_runtime::Runtime;

#[test]
fn websocket_request_copy() {
    Runtime::new()
        .eval_module(
            r#"
            let rejected = 0;
            const server = Bun.serve({port:0, hostname:"127.0.0.1",
              fetch(req, s) {
                for (const unrelated of [new Request(req.url, {headers:req.headers}), new Request(req.url + "/other", req)]) {
                  try { s.upgrade(unrelated); } catch (e) { if (e instanceof TypeError) rejected++; }
                }
                if (!s.upgrade(new Request(req.url, req))) return new Response("failed", {status:500});
                try { s.upgrade(req); } catch (e) { if (e.message.includes("already upgraded")) rejected++; }
              },
              websocket:{open() {}, message() {}}
            });
            try {
              const result = await new Promise((resolve, reject) => {
                const socket = new WebSocket("ws://127.0.0.1:" + server.port + "/copy");
                socket.onopen = () => { socket.close(); resolve("open"); };
                socket.onerror = () => reject(Error("handshake"));
              });
              if (result !== "open" || rejected !== 3) throw Error("upgrade capability");
            } finally { server.stop(true); }
            "#,
            "websocket_request_copy.mjs",
        )
        .unwrap();
}
