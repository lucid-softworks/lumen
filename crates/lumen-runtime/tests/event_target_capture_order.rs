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
            "#,
        )
        .unwrap();
    if let Completion::Throw { name, message } = result {
        panic!("{name}: {message}");
    }
}
