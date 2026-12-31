use lumen_runtime::Runtime;

#[test]
fn omitted_host_prefers_ipv6_when_available() {
    let ipv6 = std::net::TcpListener::bind("[::]:0").is_ok()
        && std::net::TcpListener::bind("[::1]:0").is_ok();
    let script = r#"
        import net from "node:net";
        const server = net.createServer(c => c.end());
        await new Promise((resolve,reject) => {
            server.on("error", reject);
            server.listen({port:0}, resolve);
        });
        try {
            const addr = server.address();
            const ipv6 = HAS_IPV6;
            if (addr.address !== (ipv6 ? "::" : "0.0.0.0")) throw Error(JSON.stringify(addr));
            await new Promise((resolve,reject) => {
                const c = net.connect({host:ipv6 ? "::1" : "127.0.0.1", port:addr.port});
                c.on("error", reject);
                c.on("connect", () => { c.destroy(); resolve(); });
            });
        } finally { server.close(); }
    "#
    .replace("HAS_IPV6", &ipv6.to_string());
    Runtime::new()
        .eval_module(&script, "net_default_listen.mjs")
        .unwrap();
}
