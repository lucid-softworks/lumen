use lumen_runtime::Runtime;

#[test]
fn v8_promise_hooks() {
    Runtime::new()
        .eval_module(
            r#"
            import { promiseHooks } from "node:v8";

            const events = [];
            const parents = new Map();

            const stop = promiseHooks.createHook({
                init(promise, parent) {
                    events.push(["init", promise]);
                    parents.set(promise, parent);
                },
                before(promise) {
                    events.push(["before", promise]);
                },
                after(promise) {
                    events.push(["after", promise]);
                },
                settled(promise) {
                    events.push(["settled", promise]);
                },
            });

            function assert(condition, message) {
                if (!condition) throw new Error(message);
            }

            function hasEvent(name, promise) {
                return events.some(
                    ([event, target]) =>
                        event === name && target === promise
                );
            }

            const parent = Promise.resolve(42);
            const child = parent.then(value => value + 1);

            assert(await child === 43, "incorrect reaction result");

            assert(hasEvent("init", parent), "missing parent init");
            assert(hasEvent("init", child), "missing child init");
            assert(parents.get(child) === parent, "incorrect parent");
            assert(hasEvent("before", child), "missing before");
            assert(hasEvent("after", child), "missing after");
            assert(hasEvent("settled", child), "missing settled");

            stop();

            const count = events.length;

            await Promise.resolve().then(() => {});

            assert(events.length === count, "hook invoked after disposal");

            for (const name of ["onInit", "onBefore", "onAfter", "onSettled"]) {
                let calls = 0;
                const dispose = promiseHooks[name](() => calls++);

                await Promise.resolve().then(() => {});

                assert(calls > 0, `${name} was not invoked`);

                dispose();

                const previous = calls;

                await Promise.resolve().then(() => {});

                assert(calls === previous, `${name} invoked after disposal`);
            }
            "#,
            "v8_promise_hooks.mjs",
        )
        .unwrap();
}
