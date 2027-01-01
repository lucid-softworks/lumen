use std::{fs, process::Command};

#[test]
fn initial_read_respects_microtask_checkpoints() {
    let path = std::env::temp_dir().join(format!("lumen-initial-read-{}.cjs", std::process::id()));
    let source = r#"
const assert = require("node:assert/strict");
const { PassThrough, Transform } = require("node:stream");
for (const mode of ["before", "after", "promise", "syncFilter", "asyncFilter"]) {
  const filter = mode.endsWith("Filter");
  const s = filter ? new Transform({
    transform(chunk, encoding, cb) {
      if (mode === "asyncFilter") queueMicrotask(cb);
      else cb();
    },
  }) : new PassThrough();
  if (mode === "before") s.end();
  s.on("readable", () => {});
  if (mode === "promise") Promise.resolve().then(() => s.end());
  if (mode === "after") s.end();
  if (filter) s.end("abc");
  setImmediate(() => {
    assert.equal(s.closed, mode !== "promise" && mode !== "asyncFilter", mode);
    if (!s.closed) s.read();
  });
}
// The same entry file can register a listener in either context.
function check(expected) {
  const s = new PassThrough();
  s.on("readable", () => {});
  Promise.resolve().then(() => s.end());
  setImmediate(() => {
    assert.equal(s.closed, expected);
    if (!s.closed) s.read();
  });
}
Promise.resolve().then(() => check(true));
setImmediate(() => check(false));
"#;
    let eval = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args(["-e", source])
        .output()
        .unwrap();
    assert!(eval.status.success() && eval.stderr.is_empty(), "{eval:?}");
    fs::write(&path, source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .arg(&path)
        .output()
        .unwrap();
    fs::remove_file(path).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
}
