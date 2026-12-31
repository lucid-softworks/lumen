use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn arrays_that_contain_themselves_convert_to_strings() {
    let source = r#"
        function same(actual, expected) {
            if (actual !== expected) throw new Error(`got ${actual}, expected ${expected}`);
        }
        const self = [1, 2];
        self.push(self, 3);
        same(String(self), '1,2,,3');
        same(self.join('-'), '1-2--3');
        same(self.toLocaleString(), '1,2,,3');

        const a = [1], b = [2, a];
        a.push(b);
        same(String(a), '1,2,');
        same(String(b), '2,1,');

        const generic = { length: 2, 0: 'a' };
        generic[1] = { toString: () => Array.prototype.join.call(generic) };
        same(Array.prototype.join.call(generic), 'a,');

        const shared = [1, 2];
        same(String([shared, shared, [shared]]), '1,2,1,2,1,2');

        const failing = [1, { toString() { throw new Error('conversion'); } }];
        let caught = false;
        try { failing.join(); } catch (error) { caught = error.message === 'conversion'; }
        same(caught, true);
        failing[1] = 5;
        same(failing.join(), '1,5');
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
