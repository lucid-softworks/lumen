use lumen_runtime::{Runtime, Value};

#[test]
fn write_stream_destroy_preserves_close_and_callback_semantics() {
    let dir = std::env::temp_dir().join(format!("lumen-write-stream-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let source = r#"
import fs from "node:fs";

const dir = FIXTURE_DIR;
const path = name => dir + "/" + name + ".txt";
const once = (stream, name) => new Promise(resolve => stream.once(name, resolve));
const check = (actual, expected) => {
  if (actual !== expected) throw new Error("Expected " + expected + ", got " + actual);
};
const record = (stream, events, reason) => {
  stream.on("finish", () => events.push("finish"));
  stream.on("error", error => events.push(error === reason ? "error:original" : "unexpected error"));
  return new Promise(resolve => stream.once("close", () => { events.push("close"); resolve(); }));
};
const closedFd = (fd) => {
  try { fs.fstatSync(fd); return false; }
  catch { return true; }
};
const eventTurn = () => new Promise(resolve => setImmediate(resolve));

{
  const name = path("corked"), stream = fs.createWriteStream(name);
  const events = [], reason = new Error("cancelled fixture");
  const close = record(stream, events, reason);
  await once(stream, "ready");
  const fd = stream.fd;
  stream.cork();
  stream.write("one", error => events.push(error === reason ? "one:original" : "wrong one"));
  stream.write("two", error => events.push(error === reason ? "two:original" : "wrong two"));
  stream.destroy(reason);
  stream.destroy(reason);
  await close;
  await eventTurn();
  check(events.join(","), "one:original,two:original,error:original,close");
  check(fs.readFileSync(name, "utf8"), "");
  check(stream.fd, null);
  check(closedFd(fd), true);
}

{
  const name = path("ending"), stream = fs.createWriteStream(name);
  const events = [], close = record(stream, events);
  await once(stream, "ready");
  stream.end(error => events.push("end:" + error?.code));
  // Dispatch queues finish for the next microtask; cancel in between.
  queueMicrotask(() => stream.destroy());
  await close;
  await eventTurn();
  check(events.join(","), "end:ERR_STREAM_DESTROYED,close");
}

{
  const name = path("normal"), stream = fs.createWriteStream(name, { encoding: "hex" });
  const events = [], close = record(stream, events);
  await once(stream, "ready");
  stream.end("64617461", () => events.push("end"));
  await close;
  await eventTurn();
  check(events.join(","), "end,finish,close");
  check(fs.readFileSync(name, "utf8"), "data");
  check(stream.fd, null);
}

{
  const name = path("borrowed");
  const fd = fs.openSync(name, "w+");
  try {
    const stream = fs.createWriteStream(name, { fd, autoClose: false });
    const events = [], close = record(stream, events);
    stream.destroy();
    await close;
    check(events.join(","), "close");
    check(closedFd(fd), false);
    fs.writeSync(fd, "owned by caller");
    check(fs.readFileSync(name, "utf8"), "owned by caller");
  } finally { fs.closeSync(fd); }
}

{
  const name = path("callback"), stream = fs.createWriteStream(name);
  const events = [], close = record(stream, events);
  await once(stream, "ready");
  stream.write("first", error => {
    events.push(error ? "bad first" : "first");
    stream.destroy();
  });
  stream.write("second", error => events.push("second:" + error?.code));
  await close;
  await eventTurn();
  check(events.join(","), "first,second:ERR_STREAM_DESTROYED,close");
  check(fs.readFileSync(name, "utf8"), "first");
}

{
  const stream = fs.createWriteStream(path("opening"));
  const events = [], close = record(stream, events);
  stream.on("open", () => { events.push("open"); stream.destroy(); });
  stream.on("ready", () => events.push("ready"));
  await close;
  await eventTurn();
  check(events.join(","), "open,close");
}

export default "six WriteStream lifecycle cases passed";
"#.replace("FIXTURE_DIR", &format!("{:?}", dir.to_string_lossy()));

    let result = {
        let mut runtime = Runtime::new();
        let result = runtime.eval_module(&source, "write-stream-destroy.mjs");
        result.map(|mut module| {
            matches!(module.get("default").unwrap(), Value::Str(s)
                if &*s == "six WriteStream lifecycle cases passed")
        })
    };
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(result.expect("WriteStream lifecycle fixture"));
}
