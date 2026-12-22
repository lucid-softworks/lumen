use lumen_runtime::Runtime;

#[test]
fn v8_promise_hooks() {
    Runtime::new()
        .eval_module(
            r#"
            import { promiseHooks } from "node:v8";
            const callback = () => {};
            for (const name of ["createHook", "onInit", "onBefore", "onAfter", "onSettled"]) {
                try {
                    promiseHooks[name](name === "createHook" ? { init: callback } : callback);
                } catch (error) {
                    if (error.message.includes("promiseHooks." + name + " is not supported")) continue;
                    throw error;
                }
                throw Error("silently accepted " + name);
            }
            "#,
            "v8_promise_hooks.mjs",
        )
        .unwrap();
}
