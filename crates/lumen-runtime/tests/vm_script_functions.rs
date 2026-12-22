use lumen_runtime::Runtime;

#[test]
fn vm_script_functions() {
    Runtime::new()
        .eval_module(
            r#"
            import vm from "node:vm";
            const ctx = vm.createContext({x: 1});
            vm.runInContext("function f() { return x; }", ctx);
            if (vm.runInContext("typeof f", ctx) !== "function" || ctx.f() !== 1) throw Error("lost function");
            ctx.x = 9;
            if (new vm.Script("f()").runInContext(ctx) !== 9) throw Error("stale context");
            let caught = false;
            try { vm.runInContext("x = 0; let f = 42; f", ctx); }
            catch (e) { caught = e instanceof SyntaxError; }
            if (!caught || ctx.x !== 9) throw Error("redeclaration");
            if (vm.runInNewContext("typeof f", {}) !== "undefined") throw Error("leak");
            if (vm.runInContext("let x = 2; x", ctx) !== 2) throw Error("ordinary property");
            "#,
            "vm_script_functions.mjs",
        )
        .unwrap();
}
