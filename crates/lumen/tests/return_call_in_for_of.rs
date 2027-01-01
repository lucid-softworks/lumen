use lumen::{bytecode::Tier, Completion, Engine};

/// A returned call runs before the iterator closes, and its value is the function's value.
#[test]
fn returned_call_in_for_of_runs_before_the_iterator_closes() {
    let source = r#"
        "use strict";
        const log = [];
        const iterable = (value, close = () => ({})) => ({
            [Symbol.iterator]: () => ({
                next: () => ({ value, done: false }),
                return() { log.push("closed"); return close(); },
            }),
        });
        const call = (x) => { log.push("called"); return x + 41; };
        function plain() { for (const x of iterable(1)) return call(x); }
        function branch(c) { for (const x of iterable(1)) return c ? call(x) : 0; }
        function closeThrows() { for (const x of iterable(1, () => { throw "close"; })) return call(x); }
        // `new.target` keeps these in the interpreter, which has a path for each kind of body.
        function interpreted() { new.target; for (const x of iterable(1)) return call(x); }
        function block() { new.target; for (const x of iterable(1)) { const y = x; return call(y); } }
        function pair() { new.target; for (const [k, v] of new Map([[0, 1]])) return call(v); }
        function pairBlock() {
            new.target;
            for (const [k, v] of new Map([[0, 1]])) { const y = v; return call(y); }
        }
        // A null or undefined resource leaves nothing to dispose.
        function using(resource) {
            new.target;
            for (using x of iterable(resource)) return call(1);
        }
        const disposable = { [Symbol.dispose]() { log.push("disposed"); } };
        Object.getPrototypeOf(new Map().entries()).return = () => { log.push("closed"); return {}; };
        const results = [];
        const runs = [
            plain, () => branch(true), closeThrows, interpreted, block, pair, pairBlock,
            () => using(null), () => using(void 0), () => using(disposable),
        ];
        for (const run of runs) {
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
                value,
                "42:called,closed 42:called,closed threw close:called,closed 42:called,closed \
                 42:called,closed 42:called,closed 42:called,closed 42:called,closed \
                 42:called,closed 42:called,disposed,closed",
                "{tier:?}"
            ),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
