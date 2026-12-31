use std::cell::RefCell;
use std::io::Write;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use lumen_runtime::{Completion, ConsoleOut, Runtime};

static NEXT_DIR: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Default)]
struct Captured(Rc<RefCell<Vec<u8>>>);
impl Write for Captured {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buffer);
        Ok(buffer.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn tls_server_accepts_verified_client_and_exchanges_data() {
    if Command::new("openssl").arg("version").output().is_err() {
        return;
    }
    let directory = std::env::temp_dir().join(format!(
        "lumen-node-tls-server-{}-{}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&directory).unwrap();
    let certificate = directory.join("cert.pem");
    let key = directory.join("key.pem");
    let generated = Command::new("openssl")
        .args([
            "req", "-x509", "-newkey", "rsa:2048", "-sha256", "-days", "1", "-nodes",
        ])
        .arg("-keyout")
        .arg(&key)
        .arg("-out")
        .arg(&certificate)
        .args([
            "-subj",
            "/CN=localhost",
            "-addext",
            "subjectAltName=DNS:localhost",
        ])
        .output()
        .unwrap();
    assert!(generated.status.success());
    let reservation = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);

    let client_cert = certificate.clone();
    let listening = directory.join("listening");
    let client_listening = listening.clone();
    let client = std::thread::spawn(move || {
        // A fixed delay is too short on slow machines: the client is refused and the server
        // waits forever.
        let deadline = Instant::now() + Duration::from_secs(30);
        while !client_listening.exists() {
            assert!(Instant::now() < deadline, "server did not start listening");
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut child = Command::new("openssl")
            .args([
                "s_client",
                "-quiet",
                "-connect",
                &format!("127.0.0.1:{port}"),
                "-servername",
                "localhost",
                "-CAfile",
            ])
            .arg(client_cert)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child.stdin.as_mut().unwrap().write_all(b"ping").unwrap();
        child.wait_with_output().unwrap()
    });

    let mut runtime = Runtime::new();
    let out = Captured::default();
    runtime.engine().ctx().op_state().put(ConsoleOut {
        out: Box::new(out.clone()),
        err: Box::new(Captured::default()),
    });
    let source = format!(
        r#"
        const fs = require("node:fs"), tls = require("node:tls");
        let connection;
        const server = tls.createServer({{ cert: fs.readFileSync({certificate:?}), key: fs.readFileSync({key:?}) }}, function(socket) {{
            connection = socket;
            socket.on("data", function(data) {{ clearTimeout(timer); console.log("server", data.toString(), socket.authorized); socket.end("pong"); server.close(); }});
        }});
        // Report a failed connection instead of waiting forever. Closing the server does not end
        // a connection that is already open.
        const timer = setTimeout(function() {{ console.log("no data from the client"); connection?.destroy(); server.close(); }}, 60000);
        server.on("tlsClientError", function(error) {{ clearTimeout(timer); console.log("tlsClientError", error.message); server.close(); }});
        server.listen({port}, "127.0.0.1", function() {{ fs.writeFileSync({listening:?}, ""); }});
    "#
    );
    match runtime.eval(&source).expect("source parses") {
        Completion::Value(_) => {}
        Completion::Throw { name, message } => panic!("uncaught {name}: {message}"),
    }
    let client = client.join().unwrap();
    let _ = std::fs::remove_dir_all(directory);
    assert_eq!(
        String::from_utf8(out.0.borrow().clone()).unwrap().trim(),
        "server ping true"
    );
    assert!(client.status.success());
    assert_eq!(client.stdout, b"pong");
}

#[test]
fn tls_client_upgrades_a_paused_tcp_socket() {
    if Command::new("openssl").arg("version").output().is_err() {
        return;
    }
    let directory = std::env::temp_dir().join(format!(
        "lumen-node-tls-upgrade-{}-{}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&directory).unwrap();
    let certificate = directory.join("cert.pem");
    let key = directory.join("key.pem");
    let generated = Command::new("openssl")
        .args([
            "req", "-x509", "-newkey", "rsa:2048", "-sha256", "-days", "1", "-nodes",
        ])
        .arg("-keyout")
        .arg(&key)
        .arg("-out")
        .arg(&certificate)
        .args(["-subj", "/CN=localhost"])
        .output()
        .unwrap();
    assert!(generated.status.success());
    let reservation = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);
    let mut runtime = Runtime::new();
    let out = Captured::default();
    runtime.engine().ctx().op_state().put(ConsoleOut {
        out: Box::new(out.clone()),
        err: Box::new(Captured::default()),
    });
    let source = format!(
        r#"
      const fs = require("node:fs"), net = require("node:net"), tls = require("node:tls");
      const server = tls.createServer({{ cert: fs.readFileSync({certificate:?}), key: fs.readFileSync({key:?}) }}, socket => {{
        socket.on("data", data => socket.end("reply:" + data));
      }});
      server.listen({port}, "127.0.0.1", () => {{
        const raw = new net.Socket({{ _deferRead: true }});
        server.on("tlsClientError", error => {{ console.log("tlsClientError", error.message); raw.destroy(); server.close(); }});
        raw.connect({port}, "127.0.0.1", () => {{
          const secure = new tls.TLSSocket(raw, {{ servername: "localhost", rejectUnauthorized: false }});
          secure.write("ping");
          secure.on("data", data => {{ console.log(data.toString()); secure.end(); server.close(); }});
        }});
      }});
    "#
    );
    match runtime.eval(&source).unwrap() {
        Completion::Value(_) => {}
        Completion::Throw { name, message } => panic!("uncaught {name}: {message}"),
    }
    let _ = std::fs::remove_dir_all(directory);
    assert_eq!(
        String::from_utf8(out.0.borrow().clone()).unwrap().trim(),
        "reply:ping"
    );
}

#[test]
fn tls_handshake_eof_cancels_queued_writes_once() {
    if Command::new("openssl").arg("version").output().is_err() {
        return;
    }
    let mut runtime = Runtime::new();
    let out = Captured::default();
    runtime.engine().ctx().op_state().put(ConsoleOut {
        out: Box::new(out.clone()),
        err: Box::new(Captured::default()),
    });
    let result = runtime.eval(r#"
        const net = require("node:net"), tls = require("node:tls");
        const server = net.createServer(peer => {
            peer.on("error", () => {});
            peer.once("data", () => peer.destroy());
        });
        server.listen(0, "127.0.0.1", () => {
            const client = tls.connect({host: "127.0.0.1", port: server.address().port, rejectUnauthorized: false});
            client.on("end", () => console.log("end"));
            client.on("error", e => console.log("error", e.code));
            client.on("close", failed => { console.log("close", failed); server.close(); });
            client.write("a", e => console.log("a", e.code));
            client.write("b", e => console.log("b", e.code));
        });
    "#).unwrap();
    assert!(matches!(result, Completion::Value(_)));
    assert_eq!(
        String::from_utf8_lossy(&out.0.borrow()).trim(),
        "end\nerror ECONNRESET\na ECANCELED\nb ECANCELED\nclose true"
    );
}
