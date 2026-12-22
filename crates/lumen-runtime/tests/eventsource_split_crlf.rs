use lumen_runtime::Runtime;
use std::io::{Read, Write};
use std::net::TcpListener;

/// Serves one event stream. Each HTTP chunk reaches the EventSource parser as its own read.
fn serve(chunks: &'static [&'static str]) -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        let mut response = String::from(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
        );
        for chunk in chunks {
            response.push_str(&format!("{:x}\r\n{chunk}\r\n", chunk.len()));
        }
        response.push_str("0\r\n\r\n");
        stream.write_all(response.as_bytes()).unwrap();
    });
    port
}

fn check(chunks: &'static [&'static str], expected: &str) {
    let source = format!(
        r#"
        const messages = [];
        const source = new EventSource("http://127.0.0.1:{}/");
        source.onmessage = (event) => messages.push(event.data);
        // The server ends the stream after the last chunk.
        await new Promise((done) => {{ source.onerror = done; }});
        source.close();
        if (JSON.stringify(messages) !== {expected:?}) throw Error(JSON.stringify(messages));
        "#,
        serve(chunks)
    );
    if let Err(error) = Runtime::new().eval_module(&source, "eventsource_split_crlf.mjs") {
        panic!("{chunks:?}: {error:?}");
    }
}

#[test]
fn eventsource_line_endings_may_span_reads() {
    // CRLF split between two reads is one line ending.
    check(&["data: a\r", "\ndata: b\r\n\r\n"], r#"["a\nb"]"#);
    check(&["data: a\r\n\r", "\ndata: b\r\n\r\n"], r#"["a","b"]"#);
    check(&["data: a\r", "\n", "\r", "\n"], r#"["a"]"#);
    // A CR that no LF follows is a line ending of its own.
    check(&["data: a\r", "data: b\r", "\r"], r#"["a\nb"]"#);
    // Only the LF right after the CR belongs to it.
    check(&["data: a\r", "\n\ndata: b\n\n"], r#"["a","b"]"#);
}
