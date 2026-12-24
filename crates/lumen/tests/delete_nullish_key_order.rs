use lumen::{bytecode::Tier, Completion, Engine};

// `delete base[key]` calls ToObject on the base before ToPropertyKey on the key, so a
// null or undefined base throws a TypeError without converting an object key.
#[test]
fn delete_on_a_nullish_base_throws_before_converting_the_key() {
    let source = r#"
        function same(actual, expected, label) {
            if (actual !== expected) throw new Error(label + ': got ' + actual + ', expected ' + expected);
        }
        function attempt(base) {
            const events = [];
            const key = {
                toString() { events.push('toString'); return 'x'; },
                valueOf() { events.push('valueOf'); return 'x'; },
            };
            let name = 'none';
            try { delete base[key]; } catch (error) { name = error.name; }
            return name + ':' + events.join(',');
        }
        function strictAttempt(base) {
            'use strict';
            let converted = false;
            const key = { toString() { converted = true; return 'x'; } };
            try { delete base[key]; } catch (error) { return error.name + ':' + converted; }
            return 'none:' + converted;
        }
        function throwingKey() {
            const sentinel = {};
            const key = { toString() { throw sentinel; } };
            try { delete null[key]; } catch (error) { return error === sentinel ? 'sentinel' : error.name; }
            return 'none';
        }
        function convertsOnObjects() {
            const events = [];
            const target = { x: 1 };
            const key = { toString() { events.push('toString'); return 'x'; } };
            const deleted = delete target[key];
            return deleted + ':' + ('x' in target) + ':' + events.join(',');
        }
        function primitiveKeys() {
            const names = [];
            for (const key of ['a', 1, Symbol('s'), undefined]) {
                try { delete null[key]; names.push('none'); } catch (error) { names.push(error.name); }
            }
            return names.join(',');
        }
        for (let i = 0; i < 3; i++) {
            same(attempt(null), 'TypeError:', 'null base');
            same(attempt(undefined), 'TypeError:', 'undefined base');
            same(strictAttempt(null), 'TypeError:false', 'strict null base');
            same(throwingKey(), 'TypeError', 'throwing key');
            same(convertsOnObjects(), 'true:false:toString', 'object base');
            same(primitiveKeys(), 'TypeError,TypeError,TypeError,TypeError', 'primitive keys');
        }
        same((0, eval)("let ran = false; try { delete null[{ toString() { ran = true; return 'x'; } }]; } catch (e) {} ran"), false, 'script eval');
        'passed'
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
