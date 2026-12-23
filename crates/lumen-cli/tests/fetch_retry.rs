#[test]
fn retry_a_misdirected_get_only_once_and_never_replay_post() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
const net = require('node:net');
let connections = 0;
const server = net.createServer(peer => {
  const id = ++connections;
  peer.once('data', data => {
    const status = id === 2 ? '200 OK' : '421 Misdirected Request';
    peer.end('HTTP/1.1 '+status+'\r\nContent-Length: 1\r\n\r\n'+id);
  });
});
server.listen(0,'127.0.0.1',async () => {
  const url = 'http://127.0.0.1:'+server.address().port;
  for (const init of [{}, {}, {method:'POST',body:'no replay'}]) {
    const response = await fetch(url,init);
    console.log(response.status,await response.text());
  }
  server.close();
});
"#,
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"200 2\n421 4\n421 5\n");
}
