use lumen_runtime::{Runtime, Value};

#[test]
fn explicit_read_position_keeps_the_sequential_cursor() {
    let path =
        std::env::temp_dir().join(format!("lumen-fs-read-position-{}.txt", std::process::id()));
    std::fs::write(&path, b"abcdef").unwrap();
    let path_arg = path.to_string_lossy();
    let mut runtime = Runtime::new();
    let result = runtime.eval_module(
        &format!(
            r#"
            import fs from 'node:fs';
const fd = fs.openSync({path_arg:?}, "r");
function read(position) {{
    const buf = Buffer.alloc(4, 46);
    const n = fs.readSync(fd, buf, 1, 2, position);
    return n + ' ' + buf.toString();
}}
let result;
try {{
    result = [read(null), read(4), read(null), read(100), read(null), read(null)].join('|');
}} finally {{
    fs.closeSync(fd);
}}
            export default result;
        "#
        ),
        "fs-read-position.mjs",
    );
    let _ = std::fs::remove_file(&path);
    let mut module = result.unwrap();
    assert!(
        matches!(module.get("default").unwrap(), Value::Str(s) if &*s == "2 .ab.|2 .ef.|2 .cd.|0 ....|2 .ef.|0 ....")
    );
}

#[test]
fn read_stream_advances_the_descriptor_only_without_an_explicit_start() {
    let path =
        std::env::temp_dir().join(format!("lumen-stream-position-{}.txt", std::process::id()));
    std::fs::write(&path, b"abcdef").unwrap();
    let source = r#"
        import fs from 'node:fs';
        const path = PATH_ARG;
        for (const [options, expected, next] of [
            [{}, "bcdef", ""],
            [{ end: 2 }, "bcd", "e"],
            [{ start: 0, end: 2 }, "abc", "b"],
            [{ start: 3 }, "def", "b"],
        ]) {
            const fd = fs.openSync(path, "r");
            try {
                const buf = Buffer.alloc(1);
                fs.readSync(fd, buf, 0, 1, null);
                const stream = fs.createReadStream(path, {
                    fd, autoClose: false, highWaterMark: 2, ...options
                });
                let data = "";
                await new Promise((resolve, reject) => {
                    stream.on("error", reject);
                    stream.on("data", chunk => { data += chunk.toString(); });
                    stream.on("end", resolve);
                });
                const n = fs.readSync(fd, buf, 0, 1, null);
                const after = buf.toString("utf8", 0, n);
                if (data !== expected || after !== next)
                    throw Error(JSON.stringify({ options, data, after, expected, next }));
            } finally {
                fs.closeSync(fd);
            }
        }
    "#
    .replace("PATH_ARG", &format!("{:?}", path.to_string_lossy()));
    let mut runtime = Runtime::new();
    let result = runtime.eval_module(&source, "fs-stream-position.mjs");
    let _ = std::fs::remove_file(path);
    result.unwrap();
}
