use lumen_runtime::Runtime;

#[test]
fn process_has_node_string_tag() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert/strict";
            import proc from "node:process";
            assert.equal(proc, process);
            assert.equal(proc + "", "[object process]");
            assert.equal(Object.prototype.toString.call(proc), "[object process]");
            assert.deepEqual(Object.getOwnPropertyDescriptor(proc, Symbol.toStringTag), {
                value: "process", writable: true, enumerable: false, configurable: false
            });
            "#,
            "process_brand.mjs",
        )
        .unwrap();
}
