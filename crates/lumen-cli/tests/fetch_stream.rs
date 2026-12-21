use std::process::Command;

#[test]
fn fetch_stream() {
    let path = std::env::temp_dir().join(format!("fetch_stream-{}.cjs", std::process::id()));
    std::fs::write(
        &path,
        r#"
const net = require("node:net");
let peer, timer;
const server = net.createServer(s => {
  peer = s;
  s.once("data", () => {
    s.write("HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nabc");
    timer = setTimeout(() => s.destroy(), 3000);
  });
});
server.listen(0, "127.0.0.1", async () => {
  try {
    const r = await fetch("http://127.0.0.1:"+server.address().port+"/");
    if (r.bodyUsed) throw Error("read too early");
    const copy = r.clone();
    const reader = r.body.getReader();
    const first = await reader.read();
    if (!r.bodyUsed || new TextDecoder().decode(first.value)!=="abc") throw Error("prefix");
    peer.end("def");
    if (await copy.text()!=="abcdef") throw Error("clone");
    if (new TextDecoder().decode((await reader.read()).value)!=="def") throw Error("tail");
    if (!(await reader.read()).done) throw Error("eof");
    console.log("ok");
  } catch (e) {console.log(String(e));}
  finally {clearTimeout(timer); server.close();}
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
