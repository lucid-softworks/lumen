use std::process::Command;

#[test]
fn socket_epipe() {
    let path = std::env::temp_dir().join(format!("socket_epipe-{}.cjs", std::process::id()));
    std::fs::write(
        &path,
        r#"
const net = require("node:net"), events = [];
const server=net.createServer(peer=>setTimeout(()=>peer.destroy(),30));
server.listen(0,"127.0.0.1",()=>{
  const s=net.connect(server.address().port,"127.0.0.1");
  s.on("error",e=>events.push("error "+e.code));
  s.on("close",hadError=>{
    server.close();
    events.push("close "+hadError);
    if(events.join()!=="false,callback EPIPE,error EPIPE,close true") throw Error(events.join());
    console.log("ok");
  });
  s.on("end",()=>Promise.resolve().then(()=>{
    events.push(s.write("test",e=>events.push("callback "+e.code)));
  }));
  s.resume();
});
"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .arg(&path)
        .output()
        .unwrap();
    std::fs::remove_file(path).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "ok");
}
