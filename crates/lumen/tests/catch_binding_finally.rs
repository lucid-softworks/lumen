use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn finally_runs_when_the_catch_parameter_throws() {
    let source = r#"
        function same(actual, expected) {
            if (!Object.is(actual, expected)) throw new Error(`got ${String(actual)}, expected ${String(expected)}`);
        }
        const log = [];

        function nullish() {
            try { throw null; } catch ({ x }) { log.push('body'); } finally { log.push('nullish'); }
        }
        let error;
        try { nullish(); } catch (e) { error = e; }
        same(error instanceof TypeError, true);

        // The error comes from a default value, and a sibling catch does not handle it.
        const boom = new Error('boom');
        const fail = () => { throw boom; };
        error = undefined;
        try {
            try { throw {}; } catch ({ x = fail() }) { log.push('body'); } finally { log.push('default'); }
        } catch (e) { error = e; }
        same(error, boom);

        // An abrupt finalizer replaces the binding error.
        function override() {
            try { throw null; } catch ([x]) { return 'body'; } finally { return 'finally'; }
        }
        same(override(), 'finally');

        // Closing a generator suspended in the binding also runs the finalizer.
        function* suspended() {
            try { throw {}; } catch ({ x = yield 1 }) { log.push('body'); } finally { log.push('closed'); }
        }
        const it = suspended();
        same(it.next().value, 1);
        same(it.return(2).value, 2);

        // A binding that succeeds still reaches the body, then the finalizer.
        try { throw { x: 'bound' }; } catch ({ x }) { log.push(x); } finally { log.push('end'); }
        same(log.join(), 'nullish,default,closed,bound,end');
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
