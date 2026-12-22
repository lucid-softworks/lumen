use lumen_runtime::Runtime;

#[test]
fn performance_entry_lookups_require_their_argument() {
    Runtime::new()
        .eval_module(
            r#"
            import { PerformanceObserver } from "node:perf_hooks";
            const missing = (call, name) => {
                let error;
                try { call(); } catch (e) { error = e; }
                if (!(error instanceof TypeError) || error.code !== "ERR_MISSING_ARGS" ||
                    error.message !== `The "${name}" argument must be specified`) {
                    throw Error(`${name}: ${error}`);
                }
            };
            const same = (actual, expected) => {
                if (actual !== expected) throw Error(`${actual} !== ${expected}`);
            };

            missing(() => performance.getEntriesByType(), "type");
            missing(() => performance.getEntriesByName(), "name");
            same(performance.getEntriesByType.length, 1);
            same(performance.getEntriesByName.length, 1);

            // An explicit undefined is an argument and is converted to a string.
            performance.mark("undefined");
            performance.mark("7");
            same(performance.getEntriesByName(undefined).length, 1);
            same(performance.getEntriesByName(7, "mark").length, 1);
            same(performance.getEntriesByName("7", undefined).length, 1);
            same(performance.getEntriesByName("7", null).length, 0);
            same(performance.getEntriesByType(undefined).length, 0);
            same(performance.getEntriesByType({ toString: () => "mark" }).length, 2);
            performance.clearMarks();

            let list;
            new PerformanceObserver((entries) => { list = entries; }).observe({ entryTypes: ["mark"] });
            performance.mark("undefined");
            performance.mark("7");
            await null;
            missing(() => list.getEntriesByType(), "type");
            missing(() => list.getEntriesByName(), "name");
            same(list.getEntriesByName(undefined).length, 1);
            same(list.getEntriesByName(7, null).length, 1);
            same(list.getEntriesByType("mark").length, 2);
            "#,
            "performance_entry_arguments.mjs",
        )
        .unwrap();
}
