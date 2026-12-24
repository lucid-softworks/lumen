use lumen::{bytecode::Tier, Completion, Engine};

// Object.assign takes each source's key list once, then reads every property's descriptor just
// before copying it. A getter or a target setter that runs in between can delete a later key or
// change whether it is enumerable. Keys added after the list is taken are not copied.
#[test]
fn object_assign_reads_each_descriptor_before_copying() {
    let source = r#"
        function same(actual, expected, label) {
            if (actual !== expected) throw new Error(label + ': got ' + actual + ', expected ' + expected);
        }
        function keys(source, target = {}) {
            return Reflect.ownKeys(Object.assign(target, source)).map(String).join();
        }
        function deleted() {
            const source = { a: 1, get b() { delete source.c; source.d = 4; return 2; }, c: 3 };
            return keys(source);
        }
        function deletedWithInheritedValue() {
            const source = { __proto__: { b: 'inherited' }, get a() { delete source.b; return 1; }, b: 2 };
            return keys(source);
        }
        function deletedSymbol() {
            const symbol = Symbol('s');
            const source = { get a() { delete source[symbol]; return 1; }, [symbol]: 2 };
            return keys(source);
        }
        function hidden() {
            const source = { get a() { Object.defineProperty(source, 'b', { enumerable: false }); return 1; }, b: 2 };
            return keys(source);
        }
        function revealed() {
            const source = { get a() { Object.defineProperty(source, 'b', { enumerable: true }); return 1; } };
            Object.defineProperty(source, 'b', { value: 2, enumerable: false, configurable: true });
            return keys(source);
        }
        function truncated() {
            const source = [1, 2, 3];
            Object.defineProperty(source, 0, { get() { source.length = 1; return 9; }, enumerable: true });
            return keys(source);
        }
        function deletedByTargetSetter() {
            const source = { a: 1, b: 2 };
            return keys(source, { set a(value) { delete source.b; } });
        }
        function unchanged() {
            const symbol = Symbol('s');
            const source = { b: 1, [symbol]: 2, 1: 3, a: 4 };
            Object.defineProperty(source, 'hidden', { value: 5, enumerable: false });
            return keys(source);
        }
        for (let i = 0; i < 3; i++) {
            same(deleted(), 'a,b', 'deleted');
            same(deletedWithInheritedValue(), 'a', 'deleted with inherited value');
            same(deletedSymbol(), 'a', 'deleted symbol');
            same(hidden(), 'a', 'hidden');
            same(revealed(), 'a,b', 'revealed');
            same(truncated(), '0', 'truncated array');
            same(deletedByTargetSetter(), 'a', 'deleted by target setter');
            same(unchanged(), '1,b,a,Symbol(s)', 'unchanged');
        }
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
