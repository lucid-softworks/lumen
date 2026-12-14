//! Numeric predicate entries must decline before any ownership or JS-visible effect.
use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn byte_predicates_match_interpreter_on_hits_and_bailouts() {
    let source = r#"
        let effects = 0;
        function other(x, n) { effects++; if (x === 223) throw 'rare'; return x + n; }
        function classify(x, n) {
            return (x >= 7 && x <= 19) || x === 0 || x == 255 || (x > 200 && other(x, n));
        }
        function inRange(x, n) { return x !== 4 && x < 64 && x != 32; }
        function call(fn, x, n) { return fn(x, n); }
        const o = {test: classify};
        function method(o, x) { return o.test(x, 2); }
        let out = [];
        for (let j = 0; j < 3; ++j) {
            for (let i = 0; i < 256; ++i) {
                try { out.push(call(classify, i, 9), call(inRange, i, 2), method(o, i)); }
                catch(e) { out.push(String(e)); }
            }
        }
        for (const x of [-0, -0.1, 0.5, 6.99, 19.5, 255.25, 256, -1, 2**32, NaN,
                         Infinity, -Infinity, '255', null, true, undefined, 12n, Symbol('s'),
                         {valueOf(){ effects++; return 12; }}]) {
            try { out.push(call(classify, x, 1), method(o, x), call(inRange, x, 0)); }
            catch(e) { out.push(e.name); }
        }
        out.push(call(classify, 210, {valueOf(){effects++;return 7;}}));
        o.test = function(x){return this === o && x + 3;};
        out.push(method(o, 30), effects);
        out.join('|')
    "#;
    let mut expected = None;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(1);
        match engine.eval(source, false).unwrap() {
            Completion::Value(v) => match &expected {
                None => expected = Some(v),
                Some(expected) => assert_eq!(&v, expected, "{tier:?}"),
            },
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
