#![cfg(target_os = "linux")]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

struct Server(Child, u16, std::sync::mpsc::Receiver<()>);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Server {
    fn start(script: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
            .env("LUMEN_TRACE_HTTP", "1")
            .args(["-e", script])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut port = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut port)
            .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let stderr = child.stderr.take().unwrap();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if line.contains("executed compiled handler") {
                    let _ = tx.send(());
                }
            }
        });
        Self(child, port.trim().parse().unwrap(), rx)
    }
    fn send(&self, input: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", self.1)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream.write_all(input.as_bytes()).unwrap();
        let mut output = String::new();
        stream.read_to_string(&mut output).unwrap();
        output
    }
    // The listening port can be visible before the event loop goes idle.
    // Retry on a fresh connection until we observe native execution.
    fn check_compiled(&self, check: impl Fn()) {
        for _ in 0..20 {
            check();
            if self.2.recv_timeout(Duration::from_millis(100)).is_ok() {
                return;
            }
        }
        panic!("No compiled execution observed");
    }
}

#[test]
fn pipelined_header_reads_and_fallback_preserve_order() {
    let server = Server::start(
        r#"
        const s=Lumen.serve(r=>new Response(r.method + ':' + r.headers.get('x-city'),
            {status:201,headers:{'X-Region':'north'}}),{hostname:'127.0.0.1',port:0})
        console.log(s.port)
    "#,
    );
    server.check_compiled(|| {
    let data=server.send("GET /a HTTP/1.1\r\nHost: test\r\nX-City: A\r\nx-city: B\r\n\r\nPUT /b HTTP/1.1\r\nHost: test\r\nX-City: C\r\nConnection: close\r\n\r\n");
    assert_eq!(data.matches("HTTP/1.1 201 Created").count(), 2, "{data}");
    assert_eq!(data.matches("X-Region: north").count(), 2);
    assert!(
        data.contains("GET:A, BHTTP/1.1") && data.ends_with("PUT:C"),
        "{data}"
    );
    });
}

#[test]
fn json_fallback_can_mutate_intrinsics_between_requests() {
    let server = Server::start(
        r#"
        const s=Lumen.serve(async r=>{
            const {city}=await r.json()
            return Response.json({place:city,source:r.headers.get('x-origin')})
        },{hostname:'127.0.0.1',port:0,onError(){
            Response.json=()=>new Response('replaced')
            return new Response('bad input')
        }})
        console.log(s.port)
    "#,
    );
    let send = |body: &str| {
        server.send(&format!("POST / HTTP/1.1\r\nHost: example.org\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body))
    };
    server.check_compiled(|| {
        assert!(send(r#"{"city":"Paris"}"#).ends_with(r#"{"place":"Paris","source":null}"#));
    });
    assert!(send(r#"{"city":"\u0041"}"#).ends_with(r#"{"place":"A","source":null}"#));
    assert!(send("{").ends_with("bad input"));
    assert!(send(r#"{"city":"Berlin"}"#).ends_with("replaced"));
}

#[test]
fn empty_connection_preserves_bad_request_and_later_requests() {
    let server = Server::start(
        r#"
        const s=Lumen.serve(()=>new Response('open'),{hostname:'127.0.0.1',port:0})
        console.log(s.port)
    "#,
    );
    let mut probe = TcpStream::connect(("127.0.0.1", server.1)).unwrap();
    probe
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    probe.shutdown(std::net::Shutdown::Write).unwrap();
    let mut bad = String::new();
    probe.read_to_string(&mut bad).unwrap();
    assert_eq!(
        bad,
        "HTTP/1.1 400 Bad Request\r\nContent-Length: 13\r\nConnection: close\r\n\r\nempty request"
    );
    server.check_compiled(|| {
        assert!(server
            .send("GET / HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n")
            .ends_with("open"));
    });
}
