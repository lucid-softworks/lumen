use lumen_runtime::Runtime;

#[test]
fn path_basename_suffix() {
    let source = r#"
        import path from "node:path";
        for (const api of [path.posix, path.win32]) {
            for (const [input, suffix, expected] of [
                ["file", "file", ""], ["dir/file", "dir/file", ""],
                ["dir/file", "file", "file"], ["file.txt", ".txt", "file"],
                ["file", undefined, "file"],
            ]) {
                if (api.basename(input, suffix) !== expected) throw Error(input + " / " + suffix);
            }
            for (const args of [[42], ["file", null], ["file", 0]]) {
                let error;
                try { api.basename(...args); } catch (e) { error = e; }
                if (!(error instanceof TypeError) || error.code !== "ERR_INVALID_ARG_TYPE") throw Error("invalid basename argument");
            }
        }
    "#;
    Runtime::new()
        .eval_module(source, "path_basename_suffix.mjs")
        .unwrap();
}
