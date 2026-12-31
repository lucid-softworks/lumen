use lumen_runtime::{Runtime, Value};

#[test]
fn http_server_rejects_http11_without_host_header() {
    let mut runtime = Runtime::new();
    let mut module = runtime
        .eval_module(
            r#"
            import http from "node:http";
            import net from "node:net";

            let calls = 0;
            const server = http.createServer((req, res) => {
              calls++;
              res.end("ok");
            });
            await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
            const port = server.address().port;

            const sendRaw = (raw) =>
              new Promise((resolve, reject) => {
                const chunks = [];
                const sock = net.connect(port, "127.0.0.1", () => sock.write(raw));
                sock.on("data", (chunk) => chunks.push(chunk));
                sock.on("end", () => resolve(Buffer.concat(chunks).toString().split("\r\n")[0]));
                sock.on("error", reject);
              });

            let missingHost, http10NoHost, withHost;
            try {
              missingHost = await sendRaw("GET / HTTP/1.1\r\nConnection: close\r\n\r\n");
              http10NoHost = await sendRaw("GET / HTTP/1.0\r\n\r\n");
              withHost = await sendRaw(`GET / HTTP/1.1\r\nHost: 127.0.0.1:${port}\r\nConnection: close\r\n\r\n`);
            } finally {
              await new Promise((resolve) => server.close(resolve));
            }
            export default JSON.stringify({ missingHost, http10NoHost, withHost, calls });
            "#,
            "http-server-missing-host.mjs",
        )
        .unwrap();

    let Value::Str(res) = module.get("default").unwrap() else {
        panic!("expected string result");
    };
    assert_eq!(
        &*res,
        r#"{"missingHost":"HTTP/1.1 400 Bad Request","http10NoHost":"HTTP/1.1 200 OK","withHost":"HTTP/1.1 200 OK","calls":2}"#
    );
}
