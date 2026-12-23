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

#[test]
fn closed_observes_truncation_without_consuming_successful_bodies() {
    let out = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
const net = require("node:net");
const server = net.createServer(peer => peer.once("data", data => {
  const length = data.toString().includes("/cut") ? 100 : 3;
  peer.end("HTTP/1.1 200 OK\r\nContent-Length: "+length+"\r\n\r\nabc");
}));
server.listen(0, "127.0.0.1", async () => {
  const url = "http://127.0.0.1:"+server.address().port;
  const timer = setTimeout(() => process.exit(2), 3000);
  const cut = await fetch(url+"/cut");
  const reader = cut.body.getReader();
  console.log(await reader.closed.then(()=>"closed",()=>"rejected"),cut.bodyUsed);
  const good = await fetch(url+"/good");
  const r = good.body.getReader();
  const closed = r.closed;
  console.log(new TextDecoder().decode((await r.read()).value));
  await closed;
  clearTimeout(timer);
  server.close();
});
"#,
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"rejected false\nabc\n");
}
