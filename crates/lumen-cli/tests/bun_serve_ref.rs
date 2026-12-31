use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

fn run(script: &str, expected: &str) {
    let setup = r#"const server = Bun.serve({
        hostname: '127.0.0.1', port: 0, fetch: () => new Response('served')
    });"#;
    let mut child = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args(["-e", &format!("{setup}\n{script}")])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            child.kill().unwrap();
            let output = child.wait_with_output().unwrap();
            panic!("server held the process open: {output:?}");
        }
        sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), expected);
}

#[test]
fn idle_unref_listener_allows_exit() {
    run("server.unref(); console.log('idle');", "idle");
}

#[test]
fn ref_keeps_listener_alive_again() {
    run(
        r#"
        if (server.unref() !== server || server.ref() !== server) throw Error('not chainable');
        // The timer cannot keep the process alive by itself.
        setTimeout(() => { console.log('alive'); server.stop(); }, 75).unref();
        "#,
        "alive",
    );
}

#[test]
fn unref_listener_still_serves_and_stays_unref_after_accept() {
    run(
        r#"
        server.unref();
        fetch(server.url.href).then(r => r.text()).then(body => console.log(body));
        "#,
        "served",
    );
}

#[test]
fn dropping_runtime_releases_an_idle_unref_listener() {
    use lumen_runtime::{Completion, Runtime};
    use std::io::ErrorKind;
    use std::net::{Ipv4Addr, TcpStream};

    let port = {
        let mut runtime = Runtime::new();
        let result = runtime
            .engine()
            .eval(
                "const s = Bun.serve({hostname:'127.0.0.1', port:0, fetch() {}}); s.unref(); s.port",
                false,
            )
            .unwrap();
        let Completion::Value(port) = result else {
            panic!("server did not report its port");
        };
        port.parse::<u16>().expect("bound port")
    };
    let address = (Ipv4Addr::LOCALHOST, port).into();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match TcpStream::connect_timeout(&address, Duration::from_millis(200)) {
            Err(e) if e.kind() == ErrorKind::ConnectionRefused => break,
            Err(e) => panic!("unexpected connection error: {e}"),
            Ok(_) => {}
        }
        assert!(Instant::now() < deadline, "listener outlived its runtime");
        sleep(Duration::from_millis(20));
    }
}
