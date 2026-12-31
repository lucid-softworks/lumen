use lumen_runtime::Runtime;

#[test]
fn win32_basename_excludes_drive_prefix() {
    Runtime::new()
        .eval_module(
            r#"
            import path from "node:path";
            import assert from "node:assert/strict";
            const { posix, win32 } = path;
            for (const [path, base] of [
                ["C:report.txt", "report.txt"], ["c:", ""], ["Z:\\", ""],
                ["D:/", ""], ["z:.profile", ".profile"], ["C:résumé.md", "résumé.md"],
                ["D:folder\\leaf", "leaf"], ["C:/folder/", "folder"],
                ["9:note", "9:note"], ["ab:note", "ab:note"], ["folder/C:note", "C:note"],
            ]) assert.equal(win32.basename(path), base, path);
            assert.equal(win32.basename("C:report.txt", ".txt"), "report");
            assert.equal(posix.basename("C:report.txt", ".txt"), "C:report");
            "#,
            "win32-basename.mjs",
        )
        .expect("Windows basename should exclude the drive prefix");
}
