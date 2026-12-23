use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn suppressed_error_ignores_extra_arguments() {
    let source = r#"
        function same(actual, expected, label) {
            if (!Object.is(actual, expected)) throw new Error(label);
        }
        const primary = {};
        const suppressed = {};
        const extra = new Proxy({cause: 'unused'}, {
            has() { throw new Error('unexpected has'); },
            get() { throw new Error('unexpected get'); }
        });
        for (const err of [
            SuppressedError(primary, suppressed, 'message', extra),
            new SuppressedError(primary, suppressed, 'message', extra),
            new SuppressedError(primary, suppressed, undefined, {cause: 'unused'})
        ]) {
            same(err.error, primary, 'error');
            same(err.suppressed, suppressed, 'suppressed');
            same(Object.hasOwn(err, 'cause'), false, 'unexpected cause');
            same(err instanceof SuppressedError, true, 'prototype');
        }
        same(new Error('message', {cause: primary}).cause, primary, 'Error cause');
        same(new AggregateError([], 'message', {cause: primary}).cause, primary, 'AggregateError cause');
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
