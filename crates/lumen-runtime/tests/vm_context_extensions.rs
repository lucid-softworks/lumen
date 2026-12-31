use lumen_runtime::Runtime;

#[test]
fn vm_context_extensions() {
    Runtime::new()
        .eval_module(
            r#"
            import vm from "node:vm";
            const inner = {value: 42};
            const options = {contextExtensions: [{value: 1}, inner]};
            const read = vm.compileFunction('"use strict"; return value', [], options);
            if (read() !== 42) throw Error("extension order");
            inner.value = 3;
            if (read() !== 3 || vm.compileFunction("return value", ["value"], options)(9) !== 9)
              throw Error("scope");
            for (const contextExtensions of [null, {}, [null], [1]]) {
              try { vm.compileFunction("return 1", [], {contextExtensions}); }
              catch (e) { if (e instanceof TypeError) continue; throw e; }
              throw Error("accepted invalid extension");
            }
            "#,
            "vm_context_extensions.mjs",
        )
        .unwrap();
}
