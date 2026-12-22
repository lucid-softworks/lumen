use lumen_runtime::Runtime;

#[test]
fn inspector_connect() {
    Runtime::new()
        .eval_module(
            r#"
            import inspector from "node:inspector";
            import promises from "node:inspector/promises";
            for (const api of [inspector, promises]) {
                const s = new api.Session();
                for (const method of ["connect", "connectToMainThread"]) {
                    try { s[method](); }
                    catch (error) {
                        if (error.message.includes("node:inspector is not available")) continue;
                        throw error;
                    }
                    throw Error(method + " silently succeeded");
                }
                s.disconnect();
            }
            "#,
            "inspector_connect.mjs",
        )
        .unwrap();
}
