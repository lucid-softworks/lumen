use lumen_runtime::Runtime;

#[test]
fn vm_context_global() {
    Runtime::new()
        .eval_module(
            r#"
import vm from "node:vm";
for (const sandbox of [{abc: 1}, new Proxy({abc: 1}, {})]) {
  const ctx = vm.createContext(sandbox);
  const run = code => vm.runInContext(code, ctx);
  if (!run("'abc' in this") || run("'absentKey' in this")) throw Error("membership");
  if (run("this") !== run("globalThis") || !run("this.globalThis === this")) throw Error("identity");
  run("this.example = 42; globalThis.otherKey = 7");
  if (sandbox.example !== 42 || sandbox.otherKey !== 7) throw Error("writes");
  if ("example" in globalThis || "otherKey" in globalThis) throw Error("leak");
}
            "#,
            "vm_context_global.mjs",
        )
        .unwrap();
}
