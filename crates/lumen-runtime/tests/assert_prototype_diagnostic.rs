use lumen_runtime::Runtime;

#[test]
fn assert_prototype_diagnostic() {
    Runtime::new()
        .eval_module(
            r#"
            import {deepStrictEqual} from "node:assert";
            class ExtendedArray extends Array {}
            const a = new ExtendedArray(), b = ["hello"];
            a[0] = "hello";
            let failure;
            try { deepStrictEqual(a, b); } catch (e) { failure = e; }
            if (failure?.code !== "ERR_ASSERTION" || failure.actual !== a || failure.expected !== b ||
                !failure.message.includes("ExtendedArray.prototype") ||
                !failure.message.includes("expected Array.prototype")) throw Error("missing prototype");
            try { deepStrictEqual(a, b, "custom"); } catch (e) { if (e.message !== "custom") throw e; }
            const proto = {get constructor() { throw Error("getter"); }};
            try { deepStrictEqual(Object.create(proto), {}); }
            catch (e) { if (e.code !== "ERR_ASSERTION") throw e; }
            "#,
            "assert_prototype_diagnostic.mjs",
        )
        .unwrap();
}
