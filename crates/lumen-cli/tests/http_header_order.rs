#[test]
fn client_keeps_header_spelling_and_insertion_order_on_the_wire() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
const net = require('node:net'), http = require('node:http');
const server = net.createServer(socket => {
  let wire = '';
  socket.on('data', part => {
    wire += part;
    if (!wire.includes('\r\n\r\n')) return;
    console.log(wire.includes('\r\nX-Zebra: 1\r\nX-Apple: 2\r\n'));
    socket.end('HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n');
    server.close();
  });
});
server.listen(0, '127.0.0.1', () => {
  http.get('http://127.0.0.1:'+server.address().port, {
    headers: {'X-Zebra':'1', 'X-Apple':'2'}
  }, res => res.resume());
});
"#,
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"true\n", "{out:?}");
}
