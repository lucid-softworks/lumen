use lumen_runtime::Runtime;

// Expected values come from Node.js 26.15.1.
#[test]
fn truncate_validates_length_without_changing_the_file() {
    let path =
        std::env::temp_dir().join(format!("lumen-truncate-length-{}.txt", std::process::id()));
    std::fs::write(&path, b"xyz").unwrap();
    let source = r#"
        import fs from "node:fs";
        import assert from "node:assert";
        const path = PATH_ARG;
        const handle = await fs.promises.open(path, "r+");
        const fd = handle.fd;
        const type = { name: "TypeError", code: "ERR_INVALID_ARG_TYPE" };
        try {
            const range = { name: "RangeError", code: "ERR_OUT_OF_RANGE" };
            for (const len of ["1", "abc", null, false, 1n, {}, 1.5, -0.5, NaN, Infinity, -(2 ** 53)]) {
                const error = typeof len === "number" ? range : type;
                assert.throws(() => fs.truncateSync(path, len), error);
                assert.throws(() => fs.ftruncateSync(fd, len), error);
                // Callback forms throw synchronously rather than calling the callback.
                assert.throws(() => fs.truncate(path, len, () => {}), error);
                assert.throws(() => fs.ftruncate(fd, len, () => {}), error);
                await assert.rejects(fs.promises.truncate(path, len), error);
                await assert.rejects(handle.truncate(len), error);
                assert.strictEqual(fs.readFileSync(path, "utf8"), "xyz");
            }

            fs.ftruncateSync(fd, 2);
            assert.strictEqual(fs.readFileSync(path, "utf8"), "xy");
            await handle.truncate(-1);
            assert.strictEqual(fs.statSync(path).size, 0);
            await fs.promises.truncate(path, 3);
            await new Promise((resolve, reject) => {
                fs.truncate(path, e => e ? reject(e) : resolve());
            });
            assert.strictEqual(fs.statSync(path).size, 0);
        } finally {
            await handle.close();
        }
        // Length validation precedes the descriptor lookup.
        assert.throws(() => fs.ftruncateSync(fd, "abc"), type);
    "#
    .replace("PATH_ARG", &format!("{:?}", path.to_string_lossy()));
    let mut runtime = Runtime::new();
    let result = runtime.eval_module(&source, "fs-truncate-length.mjs");
    let _ = std::fs::remove_file(path);
    result.unwrap();
}
