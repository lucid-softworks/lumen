use lumen_runtime::Runtime;

#[test]
fn http_dispatch() {
    Runtime::new()
        .eval_module(
            r#"
            import { createServer } from "node:http";
            const server = createServer((req, res) => {
                if (req.url.startsWith("/echo-target")) return res.end(req.url);
                if (req.url === "/bytes") {
                    const pos = req.rawHeaders.indexOf("x-test");
                    if (pos < 0 || req.rawHeaders[pos + 1] !== "yes" || req.headers["x-test"] !== "yes")
                        return res.end("bad headers");
                    const bytes = new Uint8Array([0, 97, 98, 0]).subarray(1, 3);
                    res.on("finish", () => bytes.fill(0));
                    return res.end(bytes);
                }
                if (req.url === "/encoded") return res.end("6869", "hex");
                if (req.url === "/many") {
                    res.write("one");
                    return res.end("two");
                }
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
                for (const target of ["/echo-target", "/echo-target?", "/echo-target?x"]) {
                    if (await (await fetch(url + target)).text() !== target)
                        throw Error("lost request target " + target);
                }
                if (await (await fetch(url + "/encoded")).text() !== "hi") throw Error("encoding");
                const bytes = await fetch(url + "/bytes", {headers: {"X-Test": "yes"}});
                if (await bytes.text() !== "ab") throw Error("response snapshot");
                if (await (await fetch(url + "/many")).text() !== "onetwo") throw Error("chunks");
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
