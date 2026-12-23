use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn fetch_proxy_requires_opt_in_and_respects_bypass() {
    for (enabled, bypass, proxied) in [("1", "", true), ("0", "", false), ("1", "127.0.0.1", false)]
    {
        let origin = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
        let host = origin.local_addr().unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
            .env_remove("http_proxy")
            .env_remove("no_proxy")
            .env("NODE_USE_ENV_PROXY", enabled)
            .env("NO_PROXY", bypass)
            .env(
                "HTTP_PROXY",
                format!("http://{}", proxy.local_addr().unwrap()),
            )
            .args([
                "-e",
                &format!("fetch('http://{host}/a?q=1#frag').then(r=>r.text()).then(console.log)"),
            ])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let listener = if proxied { &proxy } else { &origin };
        listener.set_nonblocking(true).unwrap();
        let start = Instant::now();
        let mut socket = loop {
            if let Ok((stream, _)) = listener.accept() {
                break stream;
            }
            if start.elapsed() > Duration::from_secs(5) {
                let _ = child.kill();
                let _ = child.wait();
                panic!("fetch did not reach expected listener");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        socket.set_nonblocking(false).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let headers: Vec<_> = BufReader::new(&socket)
            .lines()
            .map(Result::unwrap)
            .take_while(|line| !line.is_empty())
            .collect();
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
            .unwrap();
        drop(socket);
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"ok\n");
        let prefix = if proxied {
            format!("http://{host}")
        } else {
            String::new()
        };
        assert_eq!(headers[0], format!("GET {prefix}/a?q=1 HTTP/1.1"));
        assert!(headers.contains(&format!("Host: {host}")));
    }
}
