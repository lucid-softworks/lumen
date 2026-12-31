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

#[test]
fn server_response_headers_stay_in_insertion_order() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
const net = require('node:net'), http = require('node:http');
const server = http.createServer((req, res) => {
  res.setHeader('Zeta', 'z');
  res.setHeader('Alpha', 'a');
  res.end();
});
const names = list => list.filter(n => n === 'zeta' || n === 'alpha').join();
server.listen(0, '127.0.0.1', () => {
  const port = server.address().port;
  const socket = net.connect(port, '127.0.0.1', () =>
    socket.write('GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n'));
  let wire = '';
  socket.on('data', part => { wire += part; }).on('close', () => {
    console.log(names(wire.toLowerCase().split('\r\n').map(line => line.split(':')[0])));
    http.get('http://127.0.0.1:' + port, res => {
      console.log(names(res.rawHeaders.filter((_, i) => i % 2 === 0).map(name => name.toLowerCase())));
      res.resume();
      server.close();
    });
  });
});
"#,
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"zeta,alpha\nzeta,alpha\n", "{out:?}");
}
