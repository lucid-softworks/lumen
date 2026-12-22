use lumen_runtime::Runtime;

#[test]
fn fetch_refused() {
    Runtime::new()
        .eval_module(
            r#"
            import net from "node:net";
            const server = net.createServer();
            await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
            const port = server.address().port;
            await new Promise(resolve => server.close(resolve));
            let error;
            try { await fetch("http://127.0.0.1:" + port); } catch (e) { error = e; }
            if (!(error instanceof TypeError) || error.code !== undefined ||
                error.cause?.code !== "ECONNREFUSED" || error.cause.syscall !== "connect")
                throw Error("wrong error: " + error);
            "#,
            "fetch_refused.mjs",
        )
        .unwrap();
}
