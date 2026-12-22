use std::{fs, process::Command};

#[test]
fn http_invalid_header() {
    let root =
        std::env::temp_dir().join(format!("lumen-http_invalid_header-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("main.cjs"), r#"
const http=require('node:http'),net=require('node:net')
const server=http.createServer((req,res)=>{console.log('request');res.end()})
server.on('clientError',(err,socket)=>{console.log('error',err.code,err.reason);socket.destroy()})
server.listen(0,'127.0.0.1',()=>{
 const c=net.connect(server.address().port,'127.0.0.1',()=>c.write('GET / HTTP/1.1\r\nBad Header\r\n\r\n'))
 c.on('data',b=>console.log(b.toString().split('\r\n')[0]))
 c.on('close',()=>server.close())
 setTimeout(()=>{c.destroy();server.close()},2000).unref()
})
    "#).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.cjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        "error HPE_INVALID_HEADER_TOKEN Invalid header token"
    );
}
