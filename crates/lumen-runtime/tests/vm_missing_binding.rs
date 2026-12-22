use lumen_runtime::Runtime;

#[test]
fn vm_missing_binding() {
    Runtime::new()
        .eval_module(
            r#"
            import vm from "node:vm";
            for (const obj of [{}, Object.create(new Proxy({}, {get: Reflect.get}))]) {
              obj.present = undefined;
              const ctx = vm.createContext(obj);
              for (const [code, type] of [["missing()", ReferenceError], ["present()", TypeError]]) {
                let caught;
                try { vm.runInContext(code, ctx); } catch (err) { caught = err; }
                if (!(caught instanceof type)) throw Error(code);
              }
              if (vm.runInContext("typeof missing", ctx) !== "undefined" ||
                  vm.runInContext("this.missing", ctx) !== undefined) throw Error("lookup");
              vm.runInContext("localWrite = 42", ctx);
              if (obj.localWrite !== 42 || "localWrite" in globalThis) throw Error("escaped assignment");
            }
            "#,
            "vm_missing_binding.mjs",
        )
        .unwrap();
}
