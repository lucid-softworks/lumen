use lumen_runtime::Runtime;

fn run(source: &str) {
    Runtime::new()
        .eval_module(source, "win32-absolute.mjs")
        .expect("Win32 absolute paths should match Node.js");
}

#[test]
fn win32_paths_keep_their_root() {
    run(r#"
        import { win32 } from "node:path";
        import assert from "node:assert/strict";
        const same = (actual, expected) => assert.equal(actual, expected);

        same(win32.normalize("C:/a//b/"), "C:\\a\\b\\");
        same(win32.normalize("C:\\a\\..\\..\\b"), "C:\\b");
        same(win32.normalize("C:"), "C:.");
        same(win32.normalize("C:a\\..\\.."), "C:..");
        same(win32.normalize("\\\\srv\\share\\a\\..\\.."), "\\\\srv\\share\\");
        same(win32.normalize("\\\\?\\C:\\a"), "\\\\?\\C:\\a");
        same(win32.normalize("a\\..\\C:\\b"), ".\\C:\\b");

        same(win32.join("C:\\a", "..", "b"), "C:\\b");
        same(win32.join("\\\\srv", "share", "a"), "\\\\srv\\share\\a");
        same(win32.join("\\", "\\srv", "share"), "\\srv\\share");
        same(win32.join("a", ".."), ".");

        same(win32.resolve("C:\\a\\b", "..\\c"), "C:\\a\\c");
        same(win32.resolve("C:\\a", "D:\\b"), "D:\\b");
        same(win32.resolve("C:/a", "/b"), "C:\\b");
        same(win32.resolve("C:\\a", "D:\\x", "C:b"), "C:\\a\\b");
        same(win32.resolve("C:\\"), "C:\\");
        same(win32.resolve("\\\\srv\\share\\x", "..\\y"), "\\\\srv\\share\\y");
    "#);
}

#[test]
fn win32_paths_split_and_compare_by_root() {
    run(r#"
        import { win32 } from "node:path";
        import assert from "node:assert/strict";
        const same = (actual, expected) => assert.equal(actual, expected);

        same(win32.dirname("C:\\a"), "C:\\");
        same(win32.dirname("C:"), "C:");
        same(win32.dirname("C:/a//b/"), "C:/a/");
        same(win32.dirname("\\\\srv\\share\\a"), "\\\\srv\\share\\");
        same(win32.dirname("a"), ".");

        const parts = (p) => { const { root, dir, base } = win32.parse(p); return [root, dir, base].join("|"); };
        same(parts("C:\\a\\b.txt"), "C:\\|C:\\a|b.txt");
        same(parts("C:"), "C:|C:|");
        same(parts("C:file"), "C:|C:|file");
        same(parts("\\\\srv\\share\\a"), "\\\\srv\\share\\|\\\\srv\\share\\|a");
        same(parts("a\\b"), "|a|b");

        same(win32.relative("C:\\A\\b", "c:\\a\\B\\d"), "d");
        same(win32.relative("C:\\a\\b", "C:\\a\\c"), "..\\c");
        same(win32.relative("C:\\a", "D:\\b"), "D:\\b");
        same(win32.relative("C:\\a", "C:\\a"), "");
        same(win32.relative("C:\\", "\\\\c:\\share"), "share\\");

        same(win32.toNamespacedPath("C:/a/../b"), "\\\\?\\C:\\b");
        same(win32.toNamespacedPath("\\\\srv\\share\\a"), "\\\\?\\UNC\\srv\\share\\a");
        same(win32.toNamespacedPath("\\\\?\\C:\\a"), "\\\\?\\C:\\a");
    "#);
}

#[cfg(not(windows))]
#[test]
fn win32_paths_accept_a_posix_working_directory() {
    run(r#"
        import { win32 } from "node:path";
        import assert from "node:assert/strict";
        assert.notEqual(process.cwd(), "/");
        assert.equal(win32.resolve("C:file"), "C:" + win32.resolve("file"));
        assert.equal(win32.toNamespacedPath("C:file"), "\\\\?\\C:" + win32.resolve("file"));
        assert.equal(win32.resolve("."), process.cwd().replaceAll("/", "\\"));
        assert.equal(win32.relative(".", "file"), "file");
        assert.equal(win32.relative("file", "."), "..");
        assert.equal(win32.relative("\\a\\b", "\\"), "..\\..");
    "#);
}

#[cfg(windows)]
#[test]
fn joined_absolute_paths_open_files() {
    run(r#"
        import fs from "node:fs";
        import os from "node:os";
        import path from "node:path";
        import assert from "node:assert/strict";
        const dir = fs.mkdtempSync(path.join(os.tmpdir(), "lumen-win32-"));
        try {
            const file = path.join(dir, "nested", "..", "file.txt");
            fs.writeFileSync(file, "ok");
            assert.equal(fs.readFileSync(path.resolve(dir, "file.txt"), "utf8"), "ok");
            assert.ok(path.isAbsolute(path.resolve("relative")));
        } finally {
            fs.rmSync(dir, { recursive: true });
        }
    "#);
}
