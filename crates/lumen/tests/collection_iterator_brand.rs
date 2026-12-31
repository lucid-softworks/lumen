use lumen::{bytecode::Tier, Completion, Engine};

// Map and Set iterators each have their own next(), which accepts only its own kind.
#[test]
fn collection_iterator_next_rejects_the_other_kind() {
    let source = r#"
        function same(actual, expected, label) {
            if (actual !== expected) throw new Error(label + ': got ' + actual + ', expected ' + expected);
        }
        function thrownBy(run) {
            try { run(); } catch (error) { return error.constructor.name; }
            return 'no error';
        }
        const mapNext = new Map().keys().next;
        const setNext = new Set().keys().next;
        function drain(iterator) {
            const seen = [];
            for (const value of iterator) seen.push(value);
            return seen.join();
        }
        function drainPairs(iterator) {
            const seen = [];
            for (const [key, value] of iterator) seen.push(key + ':' + value);
            return seen.join();
        }
        function direct() {
            same(thrownBy(() => mapNext.call(new Set([1]).values())), 'TypeError', 'map next, set iterator');
            same(thrownBy(() => setNext.call(new Map([[1, 2]]).values())), 'TypeError', 'set next, map iterator');
            same(mapNext.call(new Map([[1, 2]]).keys()).value, 1, 'map next, map iterator');
            same(setNext.call(new Set([3]).keys()).value, 3, 'set next, set iterator');
        }
        function exhausted() {
            const iterator = new Set().values();
            same(iterator.next().done, true, 'exhausted');
            same(thrownBy(() => mapNext.call(iterator)), 'TypeError', 'map next, exhausted set iterator');
        }
        function loops() {
            const set = new Set([1]).entries();
            set.next = mapNext;
            same(thrownBy(() => drain(set)), 'TypeError', 'for-of set iterator');
            same(thrownBy(() => drainPairs(set)), 'TypeError', 'for-of set entries');
            const map = new Map([[1, 2]]).entries();
            map.next = setNext;
            same(thrownBy(() => drain(map)), 'TypeError', 'for-of map iterator');
            same(thrownBy(() => [...map]), 'TypeError', 'spread map iterator');
            same(drainPairs(new Map([[1, 2], [3, 4]])), '1:2,3:4', 'map entries');
            same(drainPairs(new Set([5]).entries()), '5:5', 'set entries');
        }
        for (let i = 0; i < 3; i++) { direct(); exhausted(); loops(); }
        'passed';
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
