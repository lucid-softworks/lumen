use lumen_runtime::Runtime;

#[test]
fn async_timer_init() {
    Runtime::new()
        .eval_module(
            r#"
            import {createHook, AsyncResource} from "node:async_hooks";
            const calls = [];
            const hook = createHook({init(...args) { calls.push(args); }});
            const resource = new AsyncResource("scope");
            hook.enable().enable();
            const timer = resource.runInAsyncScope(() => setTimeout(() => {}, 100));
            clearTimeout(timer);
            const interval = setInterval(() => {}, 100);
            clearInterval(interval);
            hook.disable();
            clearTimeout(setTimeout(() => {}, 100));
            if (calls.length !== 2 || calls[0][0] === calls[1][0] || calls[0][1] !== "Timeout" ||
                calls[0][2] !== resource.asyncId() || calls[0][3] !== timer || calls[1][3] !== interval)
              throw Error("init events");
            "#,
            "async_timer_init.mjs",
        )
        .unwrap();
}
