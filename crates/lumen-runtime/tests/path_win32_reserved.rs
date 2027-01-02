use lumen_runtime::Runtime;

// The same script passes in Node.js 26.15.1.
#[test]
fn path_win32_reserved() {
    Runtime::new()
        .eval_module(
            r#"
            import { win32 } from "node:path";
            import assert from "node:assert/strict";
            const same = (actual, expected) => assert.equal(actual, expected);

            // A parent segment must not remove the device name or turn the rest into another path.
            same(win32.normalize("CON:"), ".\\CON:.");
            same(win32.normalize("COM1:\\..\\a"), ".\\COM1:..\\a");
            same(win32.normalize("lpt\u00b9:a/b"), ".\\lpt\u00b9:a\\b");
            same(win32.normalize("aux:..\\..\\x"), ".\\aux:..\\..\\x");
            // join leaves the path as written when any part has a reserved name.
            same(win32.join("CON:", "..", "x"), "CON:\\..\\x");
            same(win32.join("a", "nul:", "..", "b/c"), "a\\nul:\\..\\b\\c");

            // These are not reserved names.
            same(win32.normalize("COM0:\\..\\a"), ".\\a");
            same(win32.normalize("CONSOLE:\\..\\a"), ".\\a");
            same(win32.normalize("CON\\..\\a"), "a");
            same(win32.join("C:\\CON", "..", "x"), "C:\\x");
            same(win32.normalize("C:\\a\\..\\b"), "C:\\b");
            "#,
            "path_win32_reserved.mjs",
        )
        .unwrap();
}
