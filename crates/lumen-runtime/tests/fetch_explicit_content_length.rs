use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

use lumen_runtime::{Runtime, Value};

fn spawn_capture_server(requests: usize) -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("local addr").port();
    let captured = Arc::new(Mutex::new(Vec::new()));
    let out = Arc::clone(&captured);
    thread::spawn(move || {
        for _ in 0..requests {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(200)));
            let mut buf = Vec::new();
            let mut tmp = [0u8; 1024];
            let header_end = loop {
                let n = stream.read(&mut tmp).unwrap_or(0);
                if n == 0 {
                    break None;
                }
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break Some(pos);
                }
            };
            let mut is_redirect = false;
            if let Some(pos) = header_end {
                let head = String::from_utf8_lossy(&buf[..pos]).to_string();
                is_redirect = head.starts_with("POST /redir ");
                let body_len: usize = head
                    .lines()
                    .find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                while buf.len() < pos + 4 + body_len {
                    let n = stream.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                }
                out.lock().unwrap().push(head);
            }
            let resp = if is_redirect {
                b"HTTP/1.1 303 See Other\r\nLocation: /final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".as_slice()
            } else {
                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".as_slice()
            };
            let _ = stream.write_all(resp);
            let _ = stream.flush();
        }
    });
    (port, captured)
}

fn content_length_headers(head: &str) -> Vec<&str> {
    head.lines()
        .filter_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.eq_ignore_ascii_case("content-length").then_some(v.trim())
        })
        .collect()
}

#[test]
fn fetch_emits_authoritative_content_length() {
    let (port, captured) = spawn_capture_server(8);
    let mut runtime = Runtime::new();
    let script = format!(
        r#"
        const stream = new ReadableStream({{
          start(c) {{ c.enqueue(new Uint8Array([1, 2, 3])); c.close(); }}
        }});
        const r1 = await fetch("http://127.0.0.1:{port}/stream", {{
          method: "POST",
          body: stream,
          duplex: "half",
          headers: {{ "Content-Length": "3" }},
        }});
        const r2 = await fetch("http://127.0.0.1:{port}/bytes", {{
          method: "POST",
          body: new Uint8Array([1, 2, 3]),
          headers: {{ "content-length": "3" }},
        }});
        const r3 = await fetch("http://127.0.0.1:{port}/override", {{
          method: "POST",
          body: new Uint8Array([1, 2, 3]),
          headers: {{ "Content-Length": "99" }},
        }});
        const r4 = await fetch("http://127.0.0.1:{port}/empty", {{
          method: "POST",
          body: new Uint8Array(0),
          headers: {{ "Content-Length": "5" }},
        }});
        const r5 = await fetch("http://127.0.0.1:{port}/get", {{
          headers: {{ "Content-Length": "5" }},
        }});
        const r6 = await fetch("http://127.0.0.1:{port}/post-no-body", {{
          method: "POST",
          headers: {{ "Content-Length": "0" }},
        }});
        const r7 = await fetch("http://127.0.0.1:{port}/redir", {{
          method: "POST",
          body: new Uint8Array([1, 2, 3]),
          headers: {{ "Content-Length": "3" }},
        }});
        export default [r1, r2, r3, r4, r5, r6, r7].map((r) => r.status).join(",") + "|" +
          (await Promise.all([r1, r2, r3, r4, r5, r6, r7].map((r) => r.text()))).join(",");
        "#
    );
    let mut module = runtime
        .eval_module(&script, "fetch-explicit-content-length.mjs")
        .unwrap();
    let Value::Str(res) = module.get("default").unwrap() else {
        panic!("expected string result");
    };
    assert_eq!(&*res, "200,200,200,200,200,200,200|ok,ok,ok,ok,ok,ok,ok");

    let heads = captured.lock().unwrap();
    assert_eq!(heads.len(), 8);
    assert_eq!(content_length_headers(&heads[0]), vec!["3"]); // stream
    assert_eq!(content_length_headers(&heads[1]), vec!["3"]); // bytes
    assert_eq!(content_length_headers(&heads[2]), vec!["3"]); // wrong override
    assert_eq!(content_length_headers(&heads[3]), vec!["0"]); // empty body
    assert!(content_length_headers(&heads[4]).is_empty()); // bodiless GET
    assert_eq!(content_length_headers(&heads[5]), vec!["0"]); // bodiless POST with Content-Length: 0
    assert_eq!(content_length_headers(&heads[6]), vec!["3"]); // POST /redir
    assert!(heads[7].starts_with("GET /final "));
    assert!(content_length_headers(&heads[7]).is_empty()); // redirected GET
}
