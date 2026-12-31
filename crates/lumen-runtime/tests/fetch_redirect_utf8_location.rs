use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;

use lumen_runtime::{Runtime, Value};

fn spawn_redirect_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("local addr").port();
    thread::spawn(move || {
        for _ in 0..4 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(200)));
            let mut buf = Vec::new();
            let mut tmp = [0u8; 1024];
            let target = loop {
                let n = stream.read(&mut tmp).unwrap_or(0);
                if n == 0 {
                    break String::new();
                }
                buf.extend_from_slice(&tmp[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf);
                    let line = head.lines().next().unwrap_or("");
                    break line.split(' ').nth(1).unwrap_or("").to_string();
                }
            };
            let resp = if target == "/redirect" {
                let mut raw =
                    b"HTTP/1.1 302 Found\r\nLocation: /caf".to_vec();
                raw.extend_from_slice("é".as_bytes());
                raw.extend_from_slice(b"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                raw
            } else if target == "/redirect-abs" {
                let mut raw = format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{port}/caf"
                )
                .into_bytes();
                raw.extend_from_slice("é?q=".as_bytes());
                raw.extend_from_slice("é".as_bytes());
                raw.extend_from_slice(b"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                raw
            } else if target.is_ascii() {
                let body = format!("ok {target}");
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .into_bytes()
            } else {
                b"HTTP/1.1 400 Bad Request\r\nContent-Length: 3\r\nConnection: close\r\n\r\nbad"
                    .to_vec()
            };
            let _ = stream.write_all(&resp);
            let _ = stream.flush();
        }
    });
    port
}

#[test]
fn fetch_percent_encodes_utf8_location_redirect() {
    let port = spawn_redirect_server();
    let mut runtime = Runtime::new();
    let script = format!(
        r#"
        const r1 = await fetch("http://127.0.0.1:{port}/redirect");
        const b1 = await r1.text();
        const r2 = await fetch("http://127.0.0.1:{port}/redirect-abs");
        const b2 = await r2.text();
        export default JSON.stringify({{
          s1: r1.status,
          b1,
          u1: r1.url,
          s2: r2.status,
          b2,
          u2: r2.url,
        }});
        "#
    );
    let mut module = runtime
        .eval_module(&script, "fetch-redirect-utf8-location.mjs")
        .unwrap();
    let Value::Str(res) = module.get("default").unwrap() else {
        panic!("expected string result");
    };
    let expected = format!(
        r#"{{"s1":200,"b1":"ok /caf%C3%A9","u1":"http://127.0.0.1:{port}/caf%C3%A9","s2":200,"b2":"ok /caf%C3%A9?q=%C3%A9","u2":"http://127.0.0.1:{port}/caf%C3%A9?q=%C3%A9"}}"#
    );
    assert_eq!(&*res, &expected);
}
