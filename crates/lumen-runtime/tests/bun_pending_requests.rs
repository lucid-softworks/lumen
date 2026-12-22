use lumen_runtime::Runtime;

#[test]
fn bun_server_counts_in_flight_requests() {
    Runtime::new()
        .eval_module(
            r#"
            let started, release;
            const entered = new Promise(resolve => { started = resolve; });
            const gate = new Promise(resolve => { release = resolve; });
            const server = Bun.serve({ hostname: "127.0.0.1", port: 0,
              async fetch(req, server) {
                const count = server.pendingRequests;
                if (new URL(req.url).pathname === "/held") {
                  started();
                  await gate;
                }
                return new Response(String(count));
              }
            });
            try {
              if (server.pendingRequests !== 0) throw Error("expected idle server");
              const first = fetch(new URL("/held", server.url).href);
              await entered;
              const second = await fetch(server.url.href);
              if (await second.text() !== "2") throw Error("expected two active requests");
              release();
              if (await (await first).text() !== "1") throw Error("expected one at first entry");
            } finally {
              release();
              await server.stop();
            }
            if (server.pendingRequests !== 0) throw Error("requests did not drain");
            "#,
            "bun_pending_requests.mjs",
        )
        .unwrap();
}
