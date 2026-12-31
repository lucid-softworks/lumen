use lumen_runtime::{Completion, Runtime};

#[test]
fn buffer_search_counts_newlines_with_view_relative_indices() {
    let source = r#"
        const chunk = Buffer.from([10, 65, 10, 10, 66, 10, 67, 10]).subarray(1, 7);
        const matches = [];
        for (let i = chunk.indexOf(10); i !== -1; i = chunk.indexOf(10, i + 1))
            matches.push(i);
        if (matches.join() !== '1,2,4' || chunk.lastIndexOf(10, -3) !== 2 ||
            chunk.includes(10, 5)) throw Error('wrong Buffer search result');
    "#;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}

#[test]
fn file_stream_buffers_keep_independent_storage_and_exact_lengths() {
    let path = std::env::temp_dir().join(format!("lumen-chunks-{}", std::process::id()));
    std::fs::write(&path, [0, 255, 10, 1, 2, 10, 3, 10]).unwrap();
    let mut runtime = Runtime::new();
    let source = format!(
        r#"
        globalThis.chunks = [];
        const stream = require('node:fs').createReadStream({path:?}, {{highWaterMark: 3}});
        stream.on('data', chunk => chunks.push(chunk));
        "#
    );
    let result = runtime.eval(&source).unwrap();
    std::fs::remove_file(path).unwrap();
    if let Completion::Throw { name, message } = result {
        panic!("{name}: {message}");
    }
    let verify = r#"
        if (chunks.length !== 3 || !chunks.every(c => Buffer.isBuffer(c) &&
            c.byteOffset === 0 && c.buffer.byteLength === c.length))
            throw Error('wrong chunk shape');
        const [a,b,c] = chunks;
        if (a.join() !== '0,255,10' || b.join() !== '1,2,10' || c.join() !== '3,10')
            throw Error('wrong file bytes');
        a[0] = 9;
        if (a.buffer === b.buffer || b[0] !== 1 || c.indexOf(10) !== 1)
            throw Error('aliased chunks');
    "#;
    if let Completion::Throw { name, message } = runtime.eval(verify).unwrap() {
        panic!("{name}: {message}");
    }
}

#[test]
fn buffer_search() {
    Runtime::new()
        .eval_module(
            r#"
            const b = Buffer.from("abcabc");
            for (const v of ["a", Buffer.from("a"), 97, new Uint8Array([97])]) {
              if (b.indexOf(v) !== 0 || b.lastIndexOf(v) !== 3 || !b.includes(v)) throw Error("needle");
            }
            if (b.indexOf("bc", -3) !== 4 || b.lastIndexOf("bc", 3) !== 1 ||
                b.indexOf("6263", "hex") !== 1 || b.lastIndexOf("a", Infinity) !== 3 ||
                b.lastIndexOf("", -1) !== 5 || b.includes("ca", 3) ||
                Buffer.from("éa").indexOf("a") !== 2) throw Error("byte offset");
            "#,
            "buffer_search.mjs",
        )
        .unwrap();
}
