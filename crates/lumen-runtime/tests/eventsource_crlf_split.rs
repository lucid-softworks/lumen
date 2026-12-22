use std::io::Write;
use std::net::TcpListener;
use std::thread;
use std::time::Duration;

use lumen_runtime::{Runtime, Value};

fn spawn_chunked_sse(batches: Vec<&'static [u8]>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("local addr").port();
    thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let mut req_buf = [0u8; 1024];
        let _ = std::io::Read::read(&mut stream, &mut req_buf);
        let _ = stream.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
        );
        let _ = stream.flush();
        for batch in batches {
            thread::sleep(Duration::from_millis(40));
            let _ = stream.write_all(batch);
            let _ = stream.flush();
        }
        thread::sleep(Duration::from_millis(50));
    });
    port
}

fn run_case(batches: Vec<&'static [u8]>, expected_events: usize) -> String {
    let port = spawn_chunked_sse(batches);
    let mut runtime = Runtime::new();
    let script = format!(
        r#"
        export default await new Promise((resolve, reject) => {{
          const events = [];
          const timer = setTimeout(() => {{
            es.close();
            resolve(JSON.stringify(events));
          }}, 1000);
          const es = new EventSource("http://127.0.0.1:{port}/events");
          es.addEventListener("message", (e) => {{
            events.push(e.data);
            if (events.length >= {expected_events}) {{
              clearTimeout(timer);
              es.close();
              resolve(JSON.stringify(events));
            }}
          }});
          es.addEventListener("error", () => {{
            clearTimeout(timer);
            es.close();
            resolve(JSON.stringify(events));
          }});
        }});
        "#
    );
    let mut module = runtime
        .eval_module(&script, "eventsource-crlf-split.mjs")
        .unwrap();
    let Value::Str(json) = module.get("default").unwrap() else {
        panic!("expected string result");
    };
    json.to_string()
}

#[test]
fn eventsource_preserves_multiline_event_when_crlf_spans_reads() {
    assert_eq!(
        run_case(vec![b"data: a\r", b"\ndata: b\r\n\r\n"], 1),
        r#"["a\nb"]"#
    );
    assert_eq!(
        run_case(vec![b"data: a\r", b"data: b\r\r"], 1),
        r#"["a\nb"]"#
    );
    assert_eq!(
        run_case(vec![b"data: a\r\n\r", b"\ndata: b\n\n"], 2),
        r#"["a","b"]"#
    );
}
