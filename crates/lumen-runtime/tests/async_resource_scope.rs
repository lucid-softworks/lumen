use lumen_runtime::Runtime;

#[test]
fn async_resource_scope() {
    Runtime::new()
        .eval_module(
            r#"
            import {AsyncResource, executionAsyncId, executionAsyncResource, triggerAsyncId} from "node:async_hooks";
            const outer = executionAsyncId();
            const a = new AsyncResource("a", {triggerAsyncId: 42});
            const result = a.runInAsyncScope(function (arg) {
                if (executionAsyncId() !== a.asyncId() || executionAsyncResource() !== a ||
                    triggerAsyncId() !== 42) throw Error("scope");
                const b = new AsyncResource("b");
                let caught;
                try { b.bind(() => {
                    if (executionAsyncId() === b.asyncId() && triggerAsyncId() === a.asyncId()) throw 7;
                })(); } catch (error) { caught = error; }
                if (caught !== 7 || executionAsyncId() !== a.asyncId()) throw Error("nested");
                return this.value + arg;
            }, {value: 3}, 4);
            if (result !== 7 || executionAsyncId() !== outer) throw Error("restore");
            "#,
            "async_resource_scope.mjs",
        )
        .unwrap();
}
