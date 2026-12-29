use lumen_runtime::Runtime;

#[test]
fn trace_events_options() {
    let source = r#"
        import trace from "node:trace_events";
        function check(options, code) {
            let error;
            try { trace.createTracing(options); } catch (e) { error = e; }
            if (!(error instanceof TypeError) || error.code !== code) throw Error("unexpected error: " + error);
        }
        const array = [];
        array.categories = ["valid"];
        for (const options of [undefined, null, 1, array, {}, { categories: "name" }, { categories: [1] }]) {
            check(options, "ERR_INVALID_ARG_TYPE");
        }
        check({ categories: [] }, "ERR_TRACE_EVENTS_CATEGORY_REQUIRED");
        const valid = trace.createTracing({ categories: ["one", "two"] });
        if (valid.categories !== "one,two" || valid.enabled) throw Error("valid categories");
    "#;
    Runtime::new()
        .eval_module(source, "trace_events_options.mjs")
        .unwrap();
}
