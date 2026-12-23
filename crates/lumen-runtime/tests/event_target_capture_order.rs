use lumen_runtime::{Completion, Runtime};

#[test]
fn capture_listeners_run_first_at_the_target() {
    let result = Runtime::new()
        .eval(
            r#"
            const target = new EventTarget();
            const seen = [];
            const add = (name, options, extra) =>
                target.addEventListener("test", () => { seen.push(name); extra?.(); }, options);
            const dispatch = (expected) => {
                seen.length = 0;
                target.dispatchEvent(new Event("test"));
                if (seen.join() !== expected) throw Error(`${seen} !== ${expected}`);
            };
            const late = () => seen.push("late");

            add("bubble 1");
            add("capture 1", true, () => target.removeEventListener("test", late));
            target.addEventListener("test", late);
            add("bubble once", { once: true });
            add("capture 2", { capture: true });
            // Registration order is kept in each group, and a removed listener does not run.
            dispatch("capture 1,capture 2,bubble 1,bubble once");
            dispatch("capture 1,capture 2,bubble 1");

            target.addEventListener("test", (event) => event.stopImmediatePropagation(), true);
            dispatch("capture 1,capture 2");

            // Each group takes its listeners when it starts, so one added during capture still runs.
            const adding = new EventTarget();
            seen.length = 0;
            adding.addEventListener("test", () => {
                seen.push("capture");
                adding.addEventListener("test", () => seen.push("added capture"), true);
                adding.addEventListener("test", () => seen.push("added bubble"));
            }, { capture: true, once: true });
            adding.dispatchEvent(new Event("test"));
            if (seen.join() !== "capture,added bubble") throw Error(`added: ${seen}`);

            // stopPropagation() lets the rest of the capture group run and skips the other group.
            const stopping = new EventTarget();
            seen.length = 0;
            stopping.addEventListener("test", () => seen.push("bubble"));
            stopping.addEventListener("test", (event) => {
                seen.push("stop");
                event.stopPropagation();
            }, true);
            stopping.addEventListener("test", () => seen.push("next capture"), true);
            stopping.dispatchEvent(new Event("test"));
            if (seen.join() !== "stop,next capture") throw Error(`stopped: ${seen}`);
            "#,
        )
        .unwrap();
    if let Completion::Throw { name, message } = result {
        panic!("{name}: {message}");
    }
}
