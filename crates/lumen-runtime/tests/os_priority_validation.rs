use lumen_runtime::Runtime;

#[test]
fn os_priority_validation() {
    let source = r#"
        import os from "node:os";
        function check(fn, type, code) {
            let error;
            try { fn(); } catch (e) { error = e; }
            if (!(error instanceof type) || error.code !== code) throw Error("unexpected error: " + error);
        }
        for (const value of [1.5, NaN, Infinity, -Infinity, -2147483649, 2147483648]) {
            check(() => os.getPriority(value), RangeError, "ERR_OUT_OF_RANGE");
            check(() => os.setPriority(value, "bad"), RangeError, "ERR_OUT_OF_RANGE");
            check(() => os.setPriority(value), RangeError, "ERR_OUT_OF_RANGE");
        }
        for (const value of [null, "1"]) {
            check(() => os.getPriority(value), TypeError, "ERR_INVALID_ARG_TYPE");
            check(() => os.setPriority(value), TypeError, "ERR_INVALID_ARG_TYPE");
        }
        check(() => os.setPriority(-21), RangeError, "ERR_OUT_OF_RANGE");
        check(() => os.setPriority(20), RangeError, "ERR_OUT_OF_RANGE");
    "#;
    Runtime::new()
        .eval_module(source, "os_priority_validation.mjs")
        .unwrap();
}
