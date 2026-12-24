//! Code after `await` or `yield` keeps the strictness of the function it belongs to.
//!
//! The interpreter tier only lost strictness in optimized builds, so run this file with
//! `--release` as well when changing `coroutine.rs`.
use lumen::{bytecode::Tier, Completion, Engine};

/// Run `source`, let its promise jobs settle, then compare the `log` array it filled.
fn check(source: &str, expected: &str) {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        // Run cold on the interpreter first, then compiled from the first call.
        for threshold in [u32::MAX, 0] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(threshold);
            for (script, expected) in [(source, None), ("log.join()", Some(expected))] {
                match engine.eval(script, false).expect("parse") {
                    Completion::Value(value) => {
                        if let Some(expected) = expected {
                            assert_eq!(value, expected, "{tier:?} {threshold}");
                        }
                    }
                    Completion::Throw { name, message } => {
                        panic!("{tier:?} {threshold}: {name}: {message}")
                    }
                }
            }
        }
    }
}

#[test]
fn undeclared_assignment_after_await_throws_reference_error() {
    check(
        r#"
        var log = [];
        (async function () {
            'use strict';
            await 0;
            try { undeclaredA = 1; log.push('no throw'); } catch (e) { log.push(e.name); }
            await 0;
            try { undeclaredB = 1; log.push('no throw'); } catch (e) { log.push(e.name); }
        })();
        "#,
        "ReferenceError,ReferenceError",
    );
}

#[test]
fn async_function_expression_name_assignment_after_await_throws_type_error() {
    check(
        r#"
        var log = [];
        (async function af() { 'use strict'; await 0; af = 1; })()
            .then(() => log.push('no throw'), e => log.push(e.name));
        "#,
        "TypeError",
    );
}

#[test]
fn async_declaration_name_stays_assignable_after_await() {
    // A declaration's name is an ordinary mutable binding, even in strict code.
    check(
        r#"
        var log = [];
        async function af() { 'use strict'; await 0; af = 1; }
        af().then(() => log.push(typeof af), e => log.push(e.name));
        "#,
        "number",
    );
}

#[test]
fn generator_assignments_after_yield_throw() {
    check(
        r#"
        var log = [];
        const own = function* gg() {
            'use strict';
            yield 0;
            try { gg = 1; yield 'no throw'; } catch (e) { yield e.name; }
        };
        const undeclared = function* () {
            'use strict';
            yield 0;
            try { undeclaredC = 1; yield 'no throw'; } catch (e) { yield e.name; }
        };
        for (const make of [own, undeclared]) {
            const it = make();
            it.next();
            log.push(it.next().value);
        }
        "#,
        "TypeError,ReferenceError",
    );
}

#[test]
fn async_generator_assignment_after_yield_and_await_throws() {
    check(
        r#"
        var log = [];
        (async () => {
            const it = (async function* () {
                'use strict';
                yield 0;
                await 0;
                try { undeclaredD = 1; yield 'no throw'; } catch (e) { yield e.name; }
            })();
            await it.next();
            log.push((await it.next()).value);
        })();
        "#,
        "ReferenceError",
    );
}

#[test]
fn inherited_strictness_survives_suspension() {
    // Strict because of the enclosing script.
    check(
        r#"
        'use strict';
        var log = [];
        (async () => { await 0; undeclaredE = 1; })()
            .then(() => log.push('no throw'), e => log.push(e.name));
        "#,
        "ReferenceError",
    );
    // Strict because of the class body.
    check(
        r#"
        var log = [];
        class C {
            async wait() { await 0; undeclaredF = 1; }
            *items() { yield 0; undeclaredG = 1; }
        }
        const it = new C().items();
        it.next();
        try { it.next(); log.push('no throw'); } catch (e) { log.push(e.name); }
        new C().wait().then(() => log.push('no throw'), e => log.push(e.name));
        "#,
        "ReferenceError,ReferenceError",
    );
}

#[test]
fn suspension_does_not_leak_strictness_either_way() {
    check(
        r#"
        var log = [];
        const strict = (function* () { 'use strict'; yield 0; yield 1; })();
        const sloppy = (function* () { yield 0; sloppyBody = 1; yield typeof sloppyBody; })();
        strict.next();
        // A strict body that parked must not make its sloppy caller strict.
        sloppyCaller = 1;
        log.push(typeof sloppyCaller);
        // A strict caller must not make a sloppy body strict.
        (function () { 'use strict'; sloppy.next(); log.push(sloppy.next().value); })();
        (async function () { 'use strict'; await 0; await 0; })();
        (async function () { await 0; sloppyAsync = 1; log.push(typeof sloppyAsync); })();
        "#,
        "number,number,number",
    );
}
