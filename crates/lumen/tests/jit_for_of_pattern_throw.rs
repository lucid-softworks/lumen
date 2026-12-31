use lumen::{bytecode::Tier, Completion, Engine};

/// The body handler of `for (const [a] of xs)` is pushed over the yielded value, which the
/// pattern then consumes. A throw from the body unwinds to a stack shorter than the handler's.
#[test]
fn a_throw_from_a_for_of_body_with_a_pattern_drops_each_value_once() {
    let source = r#"
        const list = (rows) => { for (const [key] of rows) { throw Error(key); } };
        const record = (rows) => { for (const {key} of rows) { throw {key}; } };
        const entries = (map) => { for (const [key, value] of map) { throw Error(key + value); } };
        const read = (rows, missing) => { for (const [key] of rows) { missing[key]; } };
        const binding = (rows) => { for (const [key] of rows) { throw Error("bound " + key); } };
        const inner = (rows) => {
            const seen = [];
            for (const [key] of rows) {
                try { throw Error(key); } catch (error) { seen.push(error.message); }
            }
            return seen.join();
        };

        const kept = [];
        const caught = (f, ...args) => {
            try { f(...args); } catch (error) { kept.push(error); return error; }
            throw Error("nothing was thrown");
        };
        const same = (actual, expected) => {
            if (actual !== expected) throw Error(`${actual} !== ${expected}`);
        };

        let closed = 0;
        const closing = {
            [Symbol.iterator]() {
                return { next: () => ({ done: false, value: ["closing"] }), return() { closed++; return {}; } };
            },
        };
        for (let i = 0; i < 50; i++) {
            const name = "row" + i;
            same(caught(list, [[name]]).message, name);
            same(caught(record, [{ key: name }]).key, name);
            same(caught(entries, new Map([[name, i]])).message, name + i);
            same(caught(read, [[name]], null) instanceof TypeError, true);
            same(caught(binding, [[name]]).message, "bound " + name);
            same(caught(binding, [null]) instanceof TypeError, true);
            same(caught(list, closing).message, "closing");
            same(inner([[name], ["next"]]), name + ",next");
        }
        same(closed, 50);
        same(kept.length, 350);
        // The errors are still whole after everything else was allocated and freed.
        same(kept[0].message, "row0");
        same(kept[343].message, "row49");
        "passed";
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(value) => assert_eq!(value, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
