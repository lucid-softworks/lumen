use lumen_runtime::Runtime;

#[test]
fn path_glob_print() {
    Runtime::new()
        .eval_module(
            r#"
            import path from "node:path";
            for (const ch of ["a", " ", "~", "9", "!", "]"]) {
                if (!path.matchesGlob(ch, "[[:print:]]")) throw Error("print " + ch);
            }
            for (const ch of ["\n", "\t", "\x1f", "\x7f"]) {
                if (path.matchesGlob(ch, "[[:print:]]")
                    || !path.matchesGlob(ch, "[![:print:]]")) throw Error("control");
            }
            if (!path.matchesGlob("a", "[a-z]") || !path.matchesGlob("]", "[]a]")
                || !path.matchesGlob("x!", "x[a-z[:print:]]")
                || path.matchesGlob("aa", "[[:print:]]")) throw Error("class bounds");
            "#,
            "path_glob_print.mjs",
        )
        .unwrap();
}
