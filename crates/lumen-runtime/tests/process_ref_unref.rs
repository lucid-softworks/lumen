use lumen_runtime::{Completion, Runtime};

#[test]
fn process_ref_and_unref_call_the_handle_methods() {
    let result = Runtime::new()
        .eval(
            r#"
            const proc = require("node:process");
            const calls = [];
            const log = (name) => function (...args) {
                calls.push([name, this === current, args.length].join());
            };
            let current = { ref: log("ref"), unref: log("unref") };
            const results = [proc.ref(current), proc.unref(current)];

            // The protocol symbols win over same-named methods.
            current = {
                [Symbol.for("nodejs.ref")]: log("symbol ref"),
                [Symbol.for("nodejs.unref")]: log("symbol unref"),
                ref: log("wrong"),
                unref: log("wrong"),
            };
            results.push(proc.ref(current), proc.unref(current));

            // Values without a usable method are ignored.
            for (const value of [undefined, null, 1, {}, { ref: 1, unref: 1 }]) {
                results.push(proc.ref(value), proc.unref(value));
            }

            const expected = "ref,true,0|unref,true,0|symbol ref,true,0|symbol unref,true,0";
            if (calls.join("|") !== expected) throw Error(calls.join("|"));
            if (results.some((value) => value !== undefined)) throw Error("should return undefined");
            "#,
        )
        .unwrap();
    if let Completion::Throw { name, message } = result {
        panic!("{name}: {message}");
    }
}

#[test]
fn process_unref_and_ref_toggle_a_timer() {
    let result = Runtime::new()
        .eval(
            r#"
            const timer = setTimeout(() => {}, 60_000);
            const states = [timer.hasRef()];
            process.unref(timer);
            states.push(timer.hasRef());
            process.ref(timer);
            states.push(timer.hasRef());
            clearTimeout(timer);
            if (states.join() !== "true,false,true") throw Error(states.join());
            "#,
        )
        .unwrap();
    if let Completion::Throw { name, message } = result {
        panic!("{name}: {message}");
    }
}
