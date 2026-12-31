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

#[test]
fn http_11_reuses_default_responses_and_honors_close_on_either_side() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
const net = require('node:net')
const server = Lumen.serve(req => {
  const path = new URL(req.url).pathname
  return new Response(path, path === '/stop' ? {headers: {connection: 'close'}} : {})
}, {hostname: '127.0.0.1', port: 0})
const request = (path, headers = '') => 'GET /'+path+' HTTP/1.1\r\nHost: localhost\r\n'+headers+'\r\n'
const timeout = setTimeout(() => { console.log('timeout'); process.exit(1) }, 4000)
function check(clientClose) {
  const socket = net.connect(server.port, '127.0.0.1', () => {
    socket.write(request('one') + request('two'))
  })
  let data = '', sent = false
  socket.on('data', chunk => {
    data += chunk
    if (!sent && data.includes('/two')) {
      sent = true
      socket.write(clientClose ? request('last', 'Connection: close\r\n') : request('stop'))
    }
  })
  socket.on('close', () => {
    console.log(data.split('HTTP/1.1 200').length - 1,
      data.split('Connection: keep-alive').length - 1,
      data.includes('Connection: close'), data.endsWith(clientClose ? '/last' : '/stop'))
    if (clientClose) check(false)
    else { clearTimeout(timeout); server.shutdown() }
  })
}
check(true)
"#,
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, b"3 2 true true\n3 2 true true\n");
}
