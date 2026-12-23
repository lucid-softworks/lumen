use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// Runs `on_open` on the server, 50 ms after a client connected that sends nothing by itself.
fn run(on_open: &str, expected: &[&str]) {
    let script = format!(
        r#"
const server = Bun.serve({{
  hostname: '127.0.0.1', port: 0,
  fetch(request, server) {{ if (!server.upgrade(request)) return new Response('failed'); }},
  websocket: {{
    open(ws) {{ setTimeout(() => {{ {on_open} }}, 50); }},
    message(ws, data) {{ console.log('server got', data); }},
    close(ws, code) {{ console.log('server closed', code); server.stop(); }},
  }},
}});
const client = new WebSocket(`ws://127.0.0.1:${{server.port}}`);
client.onmessage = (event) => {{ console.log('client got', event.data); client.close(1000); }};
client.onclose = (event) => console.log('client closed', event.code);
"#
    );
    let mut child = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args(["-e", &script])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            child.kill().unwrap();
            let output = child.wait_with_output().unwrap();
            panic!("the server did not finish: {output:?}");
        }
        sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    // The two ends run side by side, so only what each of them saw is fixed.
    let mut lines: Vec<_> = stdout.lines().collect();
    lines.sort_unstable();
    assert_eq!(lines, expected);
}

#[test]
fn close_returns_and_completes_the_handshake() {
    run(
        "ws.close(1000, 'bye'); console.log('returned', ws.readyState);",
        &["client closed 1000", "returned 3", "server closed 1000"],
    );
}

#[test]
fn send_reaches_a_client_that_sent_nothing() {
    run(
        "console.log('sent', ws.send('hi'));",
        &[
            "client closed 1000",
            "client got hi",
            "sent 2",
            "server closed 1000",
        ],
    );
}

#[test]
fn forced_stop_terminates_idle_upgraded_connections() {
    run(
        "server.stop(true); console.log('returned', ws.readyState);",
        &["client closed 1006", "returned 3", "server closed 1006"],
    );
}
