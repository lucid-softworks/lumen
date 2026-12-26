#[test]
fn tracing_uses_captured_intrinsics() {
    lumen_runtime::Runtime::new()
        .eval_module(
            r#"
        import {createTracing, getEnabledCategories} from "node:trace_events";
        const fail = () => { throw Error("mutable intrinsic used"); };
        const names = ["node", "v8"];
        if ("primordials" in globalThis) throw Error("exposed binding");
        Array.isArray = fail;
        Array.prototype.slice = Array.prototype.join = fail;
        Set.prototype.add = Set.prototype.delete = Set.prototype.forEach = fail;
        globalThis.Set = fail;
        const tracing = createTracing({categories:names});
        names[0] = "changed";
        tracing.enable();
        if (tracing.categories !== "node,v8" || getEnabledCategories() !== "node,v8")
            throw Error("categories");
        tracing.disable();
        if (getEnabledCategories() !== undefined) throw Error("disable");
    "#,
            "primordials.mjs",
        )
        .unwrap();
}
