use lumen_runtime::Runtime;

#[test]
fn http_server_inheritance() {
    Runtime::new()
        .eval_module(
            r#"
            import http from "node:http";
            import net from "node:net";
            const handler = () => {};
            const server = http.createServer(handler);
            if (!(http.Server.prototype instanceof net.Server)
                || net.Server.prototype instanceof http.Server
                || !(server instanceof net.Server) || !(server instanceof http.Server))
                throw Error("server prototype chain");
            if (server.listeners("request")[0] !== handler || server.listenerCount("connection"))
                throw Error("request handler attached to wrong event");
            "#,
            "http_server_inheritance.mjs",
        )
        .unwrap();
}
