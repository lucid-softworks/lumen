use lumen_runtime::Runtime;
use std::io::{Read, Write};
use std::net::TcpListener;

#[test]
fn abort_after_headers_errors_pending_and_future_reads() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        for _ in 0..3 {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = [0; 2048];
            assert!(socket.read(&mut request).unwrap() > 0);
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\nhello",
                )
                .unwrap();
            std::thread::sleep(std::time::Duration::from_millis(150));
            let _ = socket.write_all(b"late");
        }
    });
    Runtime::new()
        .eval_module(
            r#"
        for (const mode of ["retain", "drop", "before"]) {
            const ac = new AbortController();
            let response = await fetch("http://ADDRESS/", {signal: ac.signal});
            if (mode === "before") ac.abort();
            const reader = response.body.getReader();
            if (mode !== "before") {
                const first = await reader.read();
                if (new TextDecoder().decode(first.value) !== "hello") throw Error("first chunk");
            }
            if (mode === "drop") response = null;
            const pending = mode === "drop" ? reader.read() : null;
            if (pending) {
                await new Promise(resolve => setTimeout(resolve, 5));
                ac.abort(new Error("custom reason"));
            } else ac.abort();
            try {
                await (pending ?? reader.read());
                throw Error("read succeeded after abort");
            } catch (err) {
                if (err !== ac.signal.reason || (!pending && err.name !== "AbortError")) throw err;
            }
            if (response && response.status !== 200) throw Error("status");
        }
    "#
            .replace("ADDRESS", &addr.to_string())
            .as_str(),
            "fetch_body_abort.mjs",
        )
        .unwrap();
    server.join().unwrap();
}
