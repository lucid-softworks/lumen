use lumen::{bytecode::Tier, Completion, Engine};

/// A returned call runs before the iterator closes, and its value is the function's value.
#[test]
fn returned_call_in_for_of_runs_before_the_iterator_closes() {
    let source = r#"
        "use strict";
        const log = [];
        const iterable = (close) => ({
            [Symbol.iterator]: () => ({
                next: () => ({ value: 1, done: false }),
                return() { log.push("closed"); return close(); },
            }),
        });
        const call = (x) => { log.push("called"); return x + 41; };
        function plain() { for (const x of iterable(() => ({}))) return call(x); }
        function branch(c) { for (const x of iterable(() => ({}))) return c ? call(x) : 0; }
        function closeThrows() { for (const x of iterable(() => { throw "close"; })) return call(x); }
        const results = [];
        for (const run of [plain, () => branch(true), closeThrows]) {
            log.length = 0;
            let end;
            try { end = run(); } catch (e) { end = "threw " + e; }
            results.push(end + ":" + log.join());
        }
        results.join(" ")
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        match engine.eval(source, false).unwrap() {
            Completion::Value(value) => assert_eq!(
                value, "42:called,closed 42:called,closed threw close:called,closed",
                "{tier:?}"
            ),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
