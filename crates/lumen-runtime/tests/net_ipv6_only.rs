#![cfg(target_os = "linux")]
use lumen_runtime::Runtime;

#[test]
fn ipv6_only_rejects_ipv4_but_serves_ipv6() {
    if std::net::TcpListener::bind("[::1]:0").is_err() {
        return;
    }
    Runtime::new()
        .eval_module(
            r#"
        import net from "node:net";
        const server = net.createServer(c => c.end());
        await new Promise((resolve,reject) => {
          server.on("error", reject);
          server.listen({host:"::", port:0, ipv6Only:true}, resolve);
        });
        function connect(host) {
          return new Promise(resolve => {
            const c = net.connect({host, port:server.address().port});
            c.on("error", err => resolve(err.code));
            c.on("connect", () => { c.destroy(); resolve("connected"); });
          });
        }
        try {
          if (await connect("127.0.0.1") !== "ECONNREFUSED") throw Error("IPv4 accepted");
          if (await connect("::1") !== "connected") throw Error("IPv6 refused");
        } finally { server.close(); }
    "#,
            "net_ipv6_only.mjs",
        )
        .unwrap();
}
