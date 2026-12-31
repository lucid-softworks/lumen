use lumen_runtime::{Runtime, Value};

#[test]
fn read_file_consumes_remaining_descriptor_bytes_without_closing_it() {
    let path =
        std::env::temp_dir().join(format!("lumen-readfile-cursor-{}.txt", std::process::id()));
    let source = r#"
import fs from "node:fs";
const path = FIXTURE_PATH;
const tail = "a".repeat(65536) + "z";
fs.writeFileSync(path, "xy" + tail);
const check = (ok, message) => { if (!ok) throw new Error(message); };
const advance = fd => check(fs.readSync(fd, Buffer.alloc(2), 0, 2, null) === 2, "read two-byte prefix");
const asyncRead = fd => new Promise((resolve, reject) => fs.readFile(fd, "utf8",
    (error, text) => error ? reject(error) : resolve(text)));
{
    const fd = fs.openSync(path, "r");
    try {
        advance(fd);
        check(fs.readFileSync(fd, "utf8") === tail, "sync: unread tail spanning chunks");
        check(fs.readFileSync(fd, "utf8") === "", "sync: repeat read at EOF");
        check(fs.fstatSync(fd).isFile(), "sync: fd retained");
    } finally { fs.closeSync(fd); }
}
{
    const fd = fs.openSync(path, "r");
    try {
        advance(fd);
        check(await asyncRead(fd) === tail, "callback: unread tail");
        check(await asyncRead(fd) === "", "callback: repeat read at EOF");
        check(fs.fstatSync(fd).isFile(), "callback: fd retained");
    } finally { fs.closeSync(fd); }
}
{
    const handle = await fs.promises.open(path, "r");
    try {
        const first = await handle.read(Buffer.alloc(2), 0, 2, null);
        check(first.bytesRead === 2, "FileHandle: read two-byte prefix");
        check(await handle.readFile("utf8") === tail, "FileHandle: unread tail");
        check(await fs.promises.readFile(handle, "utf8") === "", "FileHandle: repeat read at EOF");
        check((await handle.stat()).isFile(), "FileHandle: fd retained");
    } finally { await handle.close(); }
}
export default "three readFile variants passed";
"#.replace("FIXTURE_PATH", &format!("{:?}", path.to_string_lossy()));
    let result = {
        let mut runtime = Runtime::new();
        let result = runtime.eval_module(&source, "read-file-cursor.mjs");
        result.map(|mut module| {
            matches!(module.get("default").unwrap(), Value::Str(s)
                if &*s == "three readFile variants passed")
        })
    };
    let _ = std::fs::remove_file(&path);
    assert!(result.expect("readFile descriptor fixture"));
}
