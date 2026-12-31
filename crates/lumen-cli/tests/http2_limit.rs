use std::process::Command;

#[test]
fn http2_limit() {
    let path = std::env::temp_dir().join(format!("http2_limit-{}.cjs", std::process::id()));
    std::fs::write(
        &path,
        r#"
const {EventEmitter}=require("node:events");
const socket=new EventEmitter(), sent=[];
socket.write=b=>{ if(b[3]===1 || b[3]===0) sent.push(b[3]+":"+b.readUInt32BE(5)) };
socket.destroy=()=>{};
const c=require("node:http2").connect("http://localhost",{createConnection:()=>socket});
socket.emit("connect");
const feed=hex=>socket.emit("data",Buffer.from(hex,"hex"));
feed("000006040000000000000300000001");
const a=c.request(), b=c.request(), d=c.request();
b.write("body");
const cancelled = c.request(); cancelled.destroy();
queueMicrotask(()=>{
if(sent.join()!=="1:1") throw Error(sent.join());
feed("00000403000000000100000000");
if(sent.join()!=="1:1,1:3,0:3") throw Error(sent.join());
feed("000006040000000000000300000002");
if(sent.join()!=="1:1,1:3,0:3,1:5") throw Error(sent.join());
c.destroy();
console.log("ok");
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
