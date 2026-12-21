use lumen_runtime::{Runtime, Value};

#[test]
fn events_on_settles_all_pending_next_calls_after_error() {
    let mut runtime = Runtime::new();
    let mut module = runtime
        .eval_module(
            r#"
            import events from "node:events";
            const { EventEmitter, on } = events;

            async function ordinary(on) {
            const emitter = new EventEmitter();
            const iterator = on(emitter, "data");
            const fixture = new Error("fixture");
            const first = iterator.next().then(() => "unexpected", err => err === fixture ? "rejected" : "unexpected");
            const checkDone = r => r.done && r.value === undefined ? "done" : "unexpected";
            const second = iterator.next().then(checkDone);
            const third = iterator.next().then(checkDone);
            emitter.emit("error", fixture);
            const during = await Promise.race([
              Promise.all([first, second, third]).then(outcomes => outcomes.join(",")),
              new Promise(resolve => setImmediate(() => resolve("pending"))),
            ]);
            const final = checkDone(await iterator.next());
            return [during, final, emitter.listenerCount("data"), emitter.listenerCount("error")].join("|");
            }

            export default await ordinary(on);
            "#,
            "events-iterator-finish.mjs",
        )
        .unwrap();
    assert!(
        matches!(module.get("default").unwrap(), Value::Str(s)
            if &*s == "rejected,done,done|done|0|0")
    );
}
