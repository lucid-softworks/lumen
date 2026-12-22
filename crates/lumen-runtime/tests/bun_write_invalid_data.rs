use lumen_runtime::Runtime;

#[test]
fn bun_write_invalid_data() {
    Runtime::new()
        .eval_module(
            r#"
            import fs from "node:fs";
            import os from "node:os";
            import path from "node:path";
            const dir = fs.mkdtempSync(path.join(os.tmpdir(), "lumen-write-"));
            const file = path.join(dir, "out.txt");
            try {
                if (await Bun.write(file, "hello") !== 5) throw Error("wrong count");
                for (const value of [{}, null, 123, { toString() { throw Error("coerced"); } }]) {
                    let caught;
                    try { await Bun.write(file, value); } catch (e) { caught = e; }
                    if (!(caught instanceof TypeError)) throw Error("expected TypeError");
                    if (await Bun.file(file).text() !== "hello") throw Error("overwritten");
                }
            } finally {
                fs.rmSync(dir, { recursive: true, force: true });
            }
            "#,
            "bun_write_invalid_data.mjs",
        )
        .unwrap();
}
