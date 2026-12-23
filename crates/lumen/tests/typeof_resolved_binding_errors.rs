use lumen::{bytecode::Tier, Completion, Engine};

// `typeof name` skips GetValue only for an unresolvable reference. When the name resolves,
// errors from reading it (a throwing global getter, a `with` proxy trap, a TDZ binding)
// must propagate instead of turning into "undefined".
#[test]
fn typeof_propagates_errors_from_resolved_bindings() {
    let source = r#"
        function same(actual, expected, label) {
            if (actual !== expected) throw new Error(label + ': got ' + actual + ', expected ' + expected);
        }
        var sentinel = {};
        Object.defineProperty(globalThis, 'throwingGlobal', {
            get() { throw sentinel; },
            configurable: true,
        });
        Object.defineProperty(globalThis, 'countedGlobal', {
            get() { reads++; return 1; },
            configurable: true,
        });
        var reads = 0;
        var trapProxy = new Proxy({}, { has() { throw sentinel; } });
        var emptyProxy = new Proxy({}, { has() { return false; } });
        var getterScope = { get scoped() { throw sentinel; } };

        function caught(fn) {
            try { return 'value:' + fn(); } catch (error) { return error === sentinel ? 'sentinel' : error.name; }
        }
        function readGlobalGetter() { return typeof throwingGlobal; }
        function readCountedGlobal() { return typeof countedGlobal; }
        function readUndeclared() { return typeof neverDeclaredAnywhere; }
        function readTdz() { return typeof later; let later; }

        for (let i = 0; i < 3; i++) {
            same(caught(readGlobalGetter), 'sentinel', 'global getter');
            same(caught(readUndeclared), 'value:undefined', 'undeclared name');
            same(caught(readTdz), 'ReferenceError', 'TDZ binding');
            same(caught(() => typeof Math), 'value:object', 'ordinary global');
        }
        reads = 0;
        same(readCountedGlobal(), 'number', 'global accessor');
        same(reads, 1, 'global accessor read once');

        same(caught(() => (0, eval)('typeof throwingGlobal')), 'sentinel', 'script eval');
        same(caught(() => (0, eval)('with (trapProxy) typeof anything')), 'sentinel', 'with has trap');
        same(caught(() => (0, eval)('with (emptyProxy) typeof anything')), 'value:undefined', 'with miss');
        same(caught(() => (0, eval)('with (getterScope) typeof scoped')), 'sentinel', 'with getter');
        same(caught(() => (0, eval)("let ran = 'undefined'; try { typeof globalLater; } catch (e) { ran = e.name; } let globalLater; ran")), 'value:ReferenceError', 'global TDZ');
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
