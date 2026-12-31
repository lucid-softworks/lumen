#[test]
fn ticket_accessors_copy_buffers_and_handle_absent_sessions() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
const tls = require('node:tls'), assert = require('node:assert');
const server = tls.createServer();
const keys = server.getTicketKeys();
assert(Buffer.isBuffer(keys));
assert.strictEqual(keys.length, 48);
keys.fill(1);
server.setTicketKeys(keys);
keys.fill(2);
server.getTicketKeys().fill(3);
assert.strictEqual(server.getTicketKeys()[0], 1);
assert.throws(() => server.setTicketKeys(Buffer.alloc(47)));
assert.throws(() => server.setTicketKeys('bad'));
assert.strictEqual(new tls.TLSSocket().getTLSTicket(), undefined);
console.log('ok');
"#,
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, b"ok\n");
}
