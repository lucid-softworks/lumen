use lumen_runtime::Runtime;

#[test]
fn nonprinting_controls_take_no_columns() {
    Runtime::new()
        .eval_module(
            r#"
            function check(text, expected) {
                const actual = Bun.stringWidth(text);
                if (actual !== expected) {
                    throw Error(JSON.stringify(text) + ": expected " + expected + ", got " + actual);
                }
            }

            for (let code = 0; code <= 0x9f; code++) {
                if (code < 0x20 || code >= 0x7f) {
                    check(String.fromCharCode(code), 0);
                }
            }

            check(" \u00a0", 2);
            check("a\n\t\r\x1b[31m界\x1b[0m", 3);
            check("e\u0301\x7f\x9f", 1);
            "#,
            "bun-string-width-controls.mjs",
        )
        .unwrap();
}
