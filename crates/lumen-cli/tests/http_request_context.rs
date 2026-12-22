use std::{fs, process::Command};

#[test]
fn http_request_context() {
    let root =
        std::env::temp_dir().join(format!("lumen-http_request_context-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("main.cjs"),
        r#"
const http = require('node:http')
const { AsyncLocalStorage } = require('node:async_hooks')
const storage = new AsyncLocalStorage()
let count = 0
const server = http.createServer((req,res) => {
  console.log(storage.getStore())
  storage.enterWith(++count)
  res.end('ok')
  if (count === 2) server.close()
})
storage.enterWith("listener")
server.listen(0, '127.0.0.1', async () => {
  for (let i = 0; i < 2; i++) {
    await new Promise(resolve => {
      http.get({host:'127.0.0.1',port:server.address().port,agent:false},res=>{
        res.on('end',resolve)
        res.resume()
      })
    })
  }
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
    assert_eq!(
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        ["listener", "listener"]
    );
}
