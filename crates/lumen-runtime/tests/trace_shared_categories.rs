use lumen_runtime::Runtime;

#[test]
fn trace_shared_categories() {
    let source = r#"
        import trace from "node:trace_events";
        const first = trace.createTracing({ categories: ["shared", "first"] });
        const second = trace.createTracing({ categories: ["shared", "second"] });
        function check(expected) {
            const active = (trace.getEnabledCategories() || "").split(",").filter(Boolean).sort();
            if (active.join(",") !== expected) throw Error("unexpected categories " + active);
        }
        first.enable();
        first.enable();
        second.enable();
        check("first,second,shared");
        first.disable();
        first.disable();
        check("second,shared");
        first.enable();
        second.disable();
        check("first,shared");
        first.disable();
        check("");
        let error;
        try { trace.createTracing({ categories: ["valid", 1] }); } catch (e) { error = e; }
        if (!error || error.code !== "ERR_INVALID_ARG_TYPE") throw Error("non-string category");
    "#;
    Runtime::new()
        .eval_module(source, "trace_shared_categories.mjs")
        .unwrap();
}
