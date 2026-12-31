use lumen_runtime::Runtime;

#[test]
fn atob_diagnostics() {
    Runtime::new()
        .eval_module(
            r#"
            for (const input of ["M", "A B C D E", "?", "T?=="]) {
              const message = input.includes("?") ? "Invalid character" : "The string to be decoded is not correctly encoded.";
              try { atob(input); throw Error("invalid base64 accepted"); }
              catch (e) { if (e.name !== "InvalidCharacterError" || e.message !== message) throw e; }
            }
            if (atob("TQ==") !== "M" || atob(" TQ\n") !== "M") throw Error("valid base64");
            "#,
            "atob_diagnostics.mjs",
        )
        .unwrap();
}

#[test]
fn web_base64_preserves_binary_strings_and_rejects_misplaced_padding() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert/strict";
            let bytes = "";
            for (let i = 0; i < 256; i++) bytes += String.fromCharCode(i);
            assert.equal(atob(btoa(bytes)), bytes);
            assert.equal(btoa("\x00\xff"), "AP8=");
            assert.equal(btoa(""), "");
            assert.equal(atob(" \r\n\t\f"), "");
            assert.equal(atob(" T\tR=\n= "), "M");
            assert.equal(atob("TWE"), "Ma");
            assert.equal(atob("TWF="), "Ma");
            assert.equal(atob({toString() { return "AA=="; }}), "\x00");
            for (const input of ["A=", "AA=", "=AAA", "AA=A", "A===", "AAAA=", "AA-_", "T\vQ==", "TQ\u00a0"]) {
                assert.throws(() => atob(input), { name: "InvalidCharacterError", message: "Invalid character" });
            }
            for (const input of ["\u0100", "\ud800", "😀"]) {
                assert.throws(() => btoa(input), { name: "InvalidCharacterError", code: 5 });
            }
            "#,
            "web_base64.mjs",
        )
        .unwrap();
}
