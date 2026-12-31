use lumen_runtime::Runtime;

#[test]
fn vm_import_callback() {
    Runtime::new()
        .eval_module(
            r#"
            import vm from "node:vm";
            const ctx = vm.createContext({});
            const source = '()=>import("example")';
            const first = vm.runInContext(source, ctx, {
              importModuleDynamically(name, referrer) {
                if (!(referrer instanceof vm.Script)) throw Error("missing script");
                if (name !== "example") throw Error(name);
                return import("node:path");
              }
            });
            const reason = new Error("loader failure");
            const second = vm.runInContext(source, ctx, {
              importModuleDynamically() { throw reason; }
            });
            if (typeof (await first()).join !== "function") throw Error("wrong loader");
            if (await second().catch(e => e) !== reason) throw Error("lost rejection");
            "#,
            "vm_import_callback.mjs",
        )
        .unwrap();
}
