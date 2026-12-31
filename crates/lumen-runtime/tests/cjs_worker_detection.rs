use lumen_runtime::Runtime;

#[test]
fn cjs_worker_detection() {
    Runtime::new()
        .eval_module(
            r#"
            import { Module } from "node:module";
            function load(source) {
              const mod = new Module("fixture.cjs");
              mod._compile(source, "fixture.cjs");
              return mod.exports;
            }
            const bundle = `
              if (typeof document === "undefined" && typeof self !== "undefined") {
                self.onmessage = () => {};
              } else {
                module.exports = { Worker: class Worker {}, argc: arguments.length };
              }
            `;
            const result = load(bundle);
            if (typeof result.Worker !== "function" || result.argc !== 5) throw Error("CommonJS branch");
            if (self !== globalThis || self.onmessage !== undefined) throw Error("global was changed");
            if (load("const self = 42; module.exports = self;") !== 42) throw Error("local binding");
            globalThis.postMessage = () => {};
            if (!load("module.exports = self === globalThis;")) throw Error("worker scope");
            "#,
            "cjs_worker_detection.mjs",
        )
        .unwrap();
}
