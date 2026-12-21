use lumen_runtime::{Runtime, Value};

#[test]
fn explicit_read_position_keeps_the_sequential_cursor() {
    let path = std::env::temp_dir().join(format!("lumen-fs-read-position-{}.txt", std::process::id()));
    std::fs::write(&path, b"abcdef").unwrap();
    let path_arg = path.to_string_lossy();
    let mut runtime = Runtime::new();
    let result = runtime.eval_module(
        &format!(r#"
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
        "#),
        "fs-read-position.mjs",
    );
    let _ = std::fs::remove_file(&path);
    let mut module = result.unwrap();
    assert!(
        matches!(module.get("default").unwrap(), Value::Str(s) if &*s == "2 .ab.|2 .ef.|2 .cd.|0 ....|2 .ef.|0 ....")
    );
}
