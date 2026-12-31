use lumen::{bytecode::Tier, Completion, Engine};

const CHECK: &str = r#"
    function same(actual, expected, label) {
        if (actual !== expected) throw new Error(`${label}: got ${actual}, expected ${expected}`);
    }
"#;

fn run_in_every_tier(source: &str, result: &str) {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        // Run cold on the interpreter first, then compiled from the first call.
        for threshold in [u32::MAX, 0] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(threshold);
            let program = format!("{CHECK}{source}");
            if let Completion::Throw { name, message } = engine.eval(&program, false).unwrap() {
                panic!("{tier:?} {threshold}: {name}: {message}");
            }
            // `eval` drains the microtask queue before it returns.
            match engine.eval(result, false).unwrap() {
                Completion::Value(value) => assert_eq!(value, "passed", "{tier:?} {threshold}"),
                Completion::Throw { name, message } => {
                    panic!("{tier:?} {threshold}: {name}: {message}")
                }
            }
        }
    }
}

#[test]
fn named_generator_expressions_read_their_own_name() {
    let source = r#"
        const plain = function* gen() { yield typeof gen; yield gen; };
        const values = [...plain()];
        same(values[0], 'function', 'typeof');
        same(values[1], plain, 'identity');

        const strict = function* gen() { 'use strict'; yield typeof gen; };
        same(strict().next().value, 'function', 'strict typeof');

        // The callee is the generator, not the function that drives it.
        function outer() {
            const inner = function* gen() { yield gen === inner; };
            return inner().next().value;
        }
        same(outer(), true, 'inside another function');

        const later = function* gen() { yield 1; yield gen === later; };
        const it = later();
        it.next();
        same(it.next().value, true, 'after yield');

        const looped = function* gen() { for (let i = 0; i < 3; i++) yield typeof gen; };
        same([...looped()].join(), 'function,function,function', 'loop');

        const make = () => function* gen() { yield gen; };
        const a = make(), b = make();
        same(a().next().value, a, 'first closure');
        same(b().next().value, b, 'second closure');

        const o = { m: function* gen() { yield gen === o.m; } };
        same(o.m().next().value, true, 'method');

        const arrow = function* gen() { const g = () => gen; yield g() === arrow; };
        same(arrow().next().value, true, 'arrow capture');

        const escaped = function* gen() { yield () => gen; };
        same(escaped().next().value(), escaped, 'escaped closure');

        const homed = function* gen(a) { let x = a; const g = () => x++; yield [g(), g(), gen === homed].join(); };
        same(homed(1).next().value, '1,2,true', 'captured local');

        const args = function* gen(x, y) { yield [x, y, typeof gen, arguments.length].join(); };
        same(args(1, 2).next().value, '1,2,function,2', 'parameters');

        const recursive = function* gen(n) { if (n > 0) { yield n; yield* gen(n - 1); } };
        same([...recursive(3)].join(), '3,2,1', 'recursion');

        const shadowedVar = function* gen() { yield typeof gen; var gen = 1; yield gen; };
        same([...shadowedVar()].join(), 'undefined,1', 'var shadow');

        const shadowedParam = function* gen(gen) { yield gen; };
        same(shadowedParam(5).next().value, 5, 'parameter shadow');

        const sloppyWrite = function* gen() { gen = 1; yield gen === sloppyWrite; };
        same(sloppyWrite().next().value, true, 'sloppy assignment');

        const strictWrite = function* gen() {
            'use strict';
            try { gen = 1; yield 'no error'; } catch (e) { yield e.constructor.name; }
        };
        same(strictWrite().next().value, 'TypeError', 'strict assignment');
        'passed'
    "#;
    run_in_every_tier(source, "'passed'");
}

#[test]
fn named_function_and_class_expressions_read_their_own_name() {
    let source = r#"
        function outer() {
            const f = function fn() { return fn === f; };
            return f() && f();
        }
        same(outer(), true, 'function identity');

        const fact = function fn(n) { return n <= 1 ? 1 : n * fn(n - 1); };
        same(fact(5), 120, 'recursion');

        const sloppyWrite = function fn() { fn = 1; return fn === sloppyWrite; };
        same(sloppyWrite(), true, 'sloppy assignment');

        const strictWrite = function fn() {
            'use strict';
            try { fn = 1; return 'no error'; } catch (e) { return e.constructor.name; }
        };
        same(strictWrite(), 'TypeError', 'strict assignment');

        const C = class K { m() { return K === C; } *g() { yield typeof K; } };
        same(new C().m(), true, 'class method');
        same(new C().g().next().value, 'function', 'class generator method');
        'passed'
    "#;
    run_in_every_tier(source, "'passed'");
}

#[test]
fn named_async_expressions_read_their_own_name() {
    let source = r#"
        var log = [];
        const af = async function fn() { await 0; return fn === af; };
        af().then(v => log.push('async ' + v));

        function outer() {
            const inner = async function fn() { await 0; return (() => fn)() === inner; };
            return inner();
        }
        outer().then(v => log.push('nested ' + v));

        const ag = async function* gen() { yield typeof gen; await 0; yield gen === ag; };
        (async () => {
            const it = ag();
            log.push('generator ' + (await it.next()).value + ' ' + (await it.next()).value);
        })();
    "#;
    let result = "log.sort().join() === 'async true,generator function true,nested true' \
                  ? 'passed' : log.join()";
    run_in_every_tier(source, result);
}
