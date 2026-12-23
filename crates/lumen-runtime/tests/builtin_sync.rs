use lumen_runtime::Runtime;

#[test]
fn builtin_sync_refreshes_existing_bindings_without_changing_export_names() {
    Runtime::new()
        .eval_module(
            r#"
        import Module, {registerHooks, syncBuiltinESMExports} from "node:module";
        const named = await import("module");
        const original = registerHooks;
        Module.registerHooks = function replacement() {};
        Module.extra = 1;
        if (named.registerHooks !== original) throw Error("premature refresh");
        syncBuiltinESMExports();
        if (registerHooks !== Module.registerHooks || named.registerHooks !== registerHooks ||
            named.default !== Module || "extra" in named) throw Error("sync");
        delete Module.registerHooks;
        syncBuiltinESMExports();
        if (registerHooks !== undefined || !("registerHooks" in named)) throw Error("delete");
        Module.registerHooks = original;
        syncBuiltinESMExports();
        if (registerHooks !== original) throw Error("restore");
    "#,
            "builtin_sync.mjs",
        )
        .unwrap();
}
