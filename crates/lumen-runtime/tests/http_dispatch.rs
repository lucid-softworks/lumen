use lumen_runtime::Runtime;

#[test]
fn http_dispatch() {
    Runtime::new()
        .eval_module(
            r#"
            import { createServer } from "node:http";
            const server = createServer((req, res) => {
                if (req.method === "GET") return res.end("ok");
                let text = "";
                req.on("data", chunk => { text += chunk.toString(); });
                req.on("end", () => setTimeout(() => {
                    res.setHeader("x-echo", "yes");
                    res.end(text);
                }, 1));
            });
            await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
            try {
                const url = "http://127.0.0.1:" + server.address().port;
                if (await (await fetch(url)).text() !== "ok") throw Error("sync response");
                const reply = await fetch(url, {method: "POST", body: "abc"});
                if (reply.headers.get("x-echo") !== "yes" || await reply.text() !== "abc")
                    throw Error("delayed response");
            } finally {
                await new Promise(resolve => server.close(resolve));
            }
            "#,
            "http_dispatch.mjs",
        )
        .unwrap();
}
