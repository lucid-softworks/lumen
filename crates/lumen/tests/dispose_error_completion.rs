use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn a_disposal_error_replaces_break_continue_and_return() {
    let source = r#"
        function same(actual, expected) {
            if (!Object.is(actual, expected)) throw new Error(`got ${String(actual)}, expected ${String(expected)}`);
        }
        const log = [];
        function res(name, error) {
            return { [Symbol.dispose]() { log.push(name); if (error) throw error; } };
        }
        function caught(run) {
            try { run(); } catch (e) { return e; }
            return 'nothing';
        }

        same(caught(() => { for (;;) { using a = res('break', 'e1'); break; } }), 'e1');
        same(caught(() => { for (let i = 0; i < 2; i++) { using a = res('continue', 'e2'); continue; } }), 'e2');
        same(caught(() => { out: { using a = res('label', 'e3'); break out; } }), 'e3');
        same(caught(() => { using a = res('return', 'e4'); return 1; }), 'e4');
        same(caught(() => { { using a = res('block', 'e5'); return 1; } }), 'e5');
        same(caught(() => { for (using a of [res('for-of', 'e6')]) break; }), 'e6');
        same(log.splice(0).join(), 'break,continue,label,return,block,for-of');

        // Later resources are still disposed, and a second error keeps the first one.
        const both = caught(() => {
            for (;;) { using a = res('a', 'first'), b = res('b', 'second'); break; }
        });
        same(both instanceof SuppressedError, true);
        same(both.error, 'first');
        same(both.suppressed, 'second');
        same(log.splice(0).join(), 'b,a');

        // Without an error the original completion stands.
        same((() => { for (;;) { using a = res('ok'); break; } return 'after'; })(), 'after');
        same((() => { using a = res('ok'); return 'value'; })(), 'value');
        'passed'
    "#;

    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        // Run cold on the interpreter first, then compiled from the first call.
        for threshold in [u32::MAX, 0] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(threshold);
            match engine.eval(source, false).unwrap() {
                Completion::Value(value) => assert_eq!(value, "passed", "{tier:?} {threshold}"),
                Completion::Throw { name, message } => {
                    panic!("{tier:?} {threshold}: {name}: {message}")
                }
            }
        }
    }
}
