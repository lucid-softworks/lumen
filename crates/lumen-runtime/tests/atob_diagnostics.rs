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
