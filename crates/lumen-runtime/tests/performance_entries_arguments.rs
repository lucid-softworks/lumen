use lumen_runtime::Runtime;

#[test]
fn performance_entry_queries_require_their_argument() {
    Runtime::new()
        .eval_module(
            r#"
import { performance, PerformanceObserver } from "node:perf_hooks";

const checkMissing = (label, target) => {
    for (const [method, name] of [["getEntriesByType", "type"], ["getEntriesByName", "name"]]) {
        let error;
        try { target[method](); } catch (e) { error = e; }
        if (!(error instanceof TypeError) || error.code !== "ERR_MISSING_ARGS" || !error.message.includes(`"${name}"`)) {
            throw Error(`${label}.${method}(): ${error}`);
        }
    }
};
checkMissing("performance", performance);

// An argument that is there but undefined matches nothing, as in Node.
performance.mark("one");
if (performance.getEntriesByName(undefined).length !== 0) throw Error("undefined name");
if (performance.getEntriesByName("one").length !== 1) throw Error("by name");
if (performance.getEntriesByType("mark").length !== 1) throw Error("by type");

const list = await new Promise((resolve) => {
    new PerformanceObserver(resolve).observe({ entryTypes: ["mark"] });
    performance.mark("two");
});
if (list.getEntriesByName("two").length !== 1) throw Error("observed entry");
checkMissing("entry list", list);
"#,
            "performance-entries-arguments.mjs",
        )
        .unwrap();
}
