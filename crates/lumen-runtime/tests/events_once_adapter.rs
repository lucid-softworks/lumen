use lumen_runtime::Runtime;

#[test]
fn once_resolves_with_or_without_listener_removal() {
    Runtime::new()
        .eval_module(
            r#"
            import { EventEmitter, once } from "node:events";
            for (const mode of ["missing", "noncallable", "normal"]) {
                const source = new EventEmitter();
                const adapter = { on: source.on.bind(source), once: source.once.bind(source) };
                if (mode === "noncallable") adapter.removeListener = false;
                const target = mode === "normal" ? source : adapter;
                const result = once(target, "exit");
                source.emit("exit", 0, "done");
                const args = await result;
                if (args.length !== 2 || args[0] !== 0 || args[1] !== "done")
                    throw Error("lost event arguments: " + mode);
                if (mode === "normal" && source.listenerCount("error") !== 0)
                    throw Error("error listener was not removed");
            }
            "#,
            "events-once-adapter.mjs",
        )
        .unwrap();
}
