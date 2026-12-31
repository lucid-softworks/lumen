use std::{fs, process::Command};
#[test]
fn http2_responds_with_files_and_borrowed_descriptors() {
    let dir = std::env::temp_dir().join(format!("lumen-h2-files-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("data"), "abcdef").unwrap();
    let output=Command::new(env!("CARGO_BIN_EXE_lumen-cli")).current_dir(&dir).args(["-e",r#"
 const h=require("node:http2"), fs=require("node:fs");
 const fd=fs.openSync("data","r");
 const server=h.createServer();
 server.on("stream",(stream,headers)=>{
   switch(headers[":path"]){
     case "/file": return stream.respondWithFile("data");
     case "/fd": return stream.respondWithFD(fd,{}, {offset:1,length:3});
     default: return stream.respondWithFile("absent",{}, {onError(){stream.respond({":status":404});stream.end("missing");}});
   }
 });
 server.listen(0,"127.0.0.1",async ()=>{
    const client=h.connect("http://127.0.0.1:"+server.address().port);
    try {
      for(const path of ["/file","/fd","/missing"]) {
        await new Promise((resolve,reject)=>{
          const req=client.request({":path":path});
          let text="", status;
          req.on("response",h=>status=h[":status"]);
          req.on("data",b=>text+=b);
          req.on("error",reject);
          req.on("end",()=>{console.log(status,text);resolve()});
          req.end();
        });
      }
      console.log(fs.readFileSync(fd,"utf8"));
    } finally {fs.closeSync(fd);client.close();server.close();}
 });
 "#]).output().unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .replace("\r\n", "\n"),
        "200 abcdef\n200 bcd\n404 missing\nabcdef",
        "{output:?}"
    );
}
