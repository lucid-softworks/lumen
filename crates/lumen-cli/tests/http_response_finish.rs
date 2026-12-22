use std::{fs, process::Command};

#[test]
fn http_response_finish() {
    let root =
        std::env::temp_dir().join(format!("lumen-http_response_finish-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("main.cjs"),
        r#"
const http=require('node:http')
const server=http.createServer((req,res)=>{
  console.log('cork',typeof res.cork,typeof res.uncork)
  res.cork()
  console.log("during",res.writableCorked)
  res.writeHead(200)
  res.uncork?.()
  res.on('finish',()=>{
    console.log('finish')
    res.end(err=>console.log('second end',err?.code))
  })
  res.end('ok')
  console.log('after',res.writableCorked)
})
server.listen(0,'127.0.0.1',()=>{
  http.get({host:'127.0.0.1',port:server.address().port},res=>{
    res.resume()
    res.on('end',()=>server.close())
  })
})
    "#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.cjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let mut lines = stdout.lines().collect::<Vec<_>>();
    lines.sort();
    assert_eq!(
        lines,
        [
            "after 0",
            "cork function function",
            "during 1",
            "finish",
            "second end ERR_STREAM_ALREADY_FINISHED"
        ]
    );
}
