use lumen_runtime::{Runtime, Value};

#[test]
fn dir_closes_explicitly_and_when_async_iteration_exits() {
    let dir = std::env::temp_dir().join(format!("lumen-fs-dir-close-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), b"a").unwrap();
    std::fs::write(dir.join("b.txt"), b"b").unwrap();

    let source = r#"
import fs from "node:fs";
import { opendir } from "node:fs/promises";

const path = FIXTURE_DIR;
function check(value, label) {
  if (!value) throw new Error(label);
}
function throwsClosed(fn, label) {
  try { fn(); }
  catch (error) { check(error.code === "ERR_DIR_CLOSED", label + ": " + error); return; }
  throw new Error(label + " did not throw");
}
async function rejectsClosed(promise, label) {
  try { await promise; }
  catch (error) { check(error.code === "ERR_DIR_CLOSED", label + ": " + error); return; }
  throw new Error(label + " did not reject");
}

{
  const dir = fs.opendirSync(path);
  check(dir.readSync().isFile(), "sync read before close");
  dir.closeSync();
  throwsClosed(() => dir.readSync(), "readSync after close");
  throwsClosed(() => dir.read(() => {}), "callback read after close");
  throwsClosed(() => dir.closeSync(), "closeSync after close");
  await rejectsClosed(dir.read(), "promise read after close");
  await rejectsClosed(dir.close(), "promise close after close");
  let returned = false;
  const result = new Promise(resolve => {
    dir.close(error => resolve(returned && error?.code === "ERR_DIR_CLOSED"));
    returned = true;
  });
  check(await result, "callback close after close reports error asynchronously");
}

{
  const dir = await new Promise((resolve, reject) => {
    fs.opendir(path, (error, dir) => error ? reject(error) : resolve(dir));
  });
  const entry = await new Promise((resolve, reject) => {
    dir.read((error, entry) => error ? reject(error) : resolve(entry));
  });
  check(entry.isFile(), "callback read before close");
  await new Promise((resolve, reject) => {
    dir.close(error => error ? reject(error) : resolve());
  });
  await rejectsClosed(dir.read(), "callback closed the directory");
}

{
  const dir = await opendir(path);
  check((await dir.read()).isFile(), "promise read before close");
  check((await dir.read()).isFile(), "second promise read before close");
  check((await dir.read()) === null, "explicit read of an open directory at EOF");
  await dir.close();
  throwsClosed(() => dir.readSync(), "promise close closes the directory");
}

for (const mode of ["exhaust", "break", "throw"]) {
  const dir = await opendir(path);
  const marker = new Error("loop body");
  const seen = [];
  try {
    for await (const entry of dir) {
      seen.push(entry.name);
      if (mode === "break") break;
      if (mode === "throw") throw marker;
    }
    check(mode !== "throw", "loop body error propagates");
  } catch (error) {
    if (mode !== "throw" || error !== marker) throw error;
  }
  check(seen.length === (mode === "exhaust" ? 2 : 1), "entries returned: " + mode);
  if (mode === "exhaust") check(seen.sort().join(",") === "a.txt,b.txt", "entry names");
  await rejectsClosed(dir.read(), "iterator closed after " + mode);
}

export default "Dir lifecycle passed";
"#
    .replace("FIXTURE_DIR", &format!("{:?}", dir.to_string_lossy()));
    let result = {
        let mut runtime = Runtime::new();
        runtime
            .eval_module(&source, "fs-dir-close.mjs")
            .map(|mut module| {
                matches!(module.get("default").unwrap(), Value::Str(value)
                if &*value == "Dir lifecycle passed")
            })
    };

    std::fs::remove_dir_all(&dir).unwrap();
    assert!(result.expect("fs.Dir lifecycle fixture"));
}
