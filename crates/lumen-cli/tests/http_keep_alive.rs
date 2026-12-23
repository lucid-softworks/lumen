#[test]
fn explicit_keep_alive_serves_a_second_request_on_the_same_socket() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
const http=require('node:http'),net=require('node:net')
let count=0
const server=http.createServer((req,res)=>{
  ++count
  res.setHeader('Connection',count===1?'keep-alive':'close')
  res.end('reply-'+count)
})
server.listen(0,'127.0.0.1',()=>{
  const c=net.connect(server.address().port,'127.0.0.1',()=>send('keep-alive'))
  function send(mode){c.write('GET / HTTP/1.1\r\nHost: localhost\r\nConnection: '+mode+'\r\n\r\n')}
  let body='',sent=false
  c.on('data',b=>{
    body+=b
    if(!sent && body.includes('reply-1')){sent=true;send('close')}
  })
  c.on('close',()=>{console.log('served',count,body.includes('reply-2'));server.close()})
})

"#,
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, b"served 2 true\n");
}
