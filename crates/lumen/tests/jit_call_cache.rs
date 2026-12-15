use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn cached_calls_preserve_dispatch_receivers_and_operand_ownership() {
    check(include_str!("fixtures/jit-call-cache.js"));
}

#[test]
fn packed_shift_and_dispatch_with_live_proxies() {
    check(include_str!("fixtures/packed-shift-dispatch.js"));
}

fn check(source: &str) {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        for threshold in [0, 8] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(threshold);
            match engine.eval(source, false).unwrap() {
                Completion::Value(value) => assert_eq!(value, "passed", "{tier:?}, {threshold}"),
                Completion::Throw { name, message } => {
                    panic!("{tier:?}, {threshold}: {name}: {message}")
                }
            }
        }
    }
}

#[test]
fn shared_call_stubs_keep_site_state_and_exception_edges() {
    let source = r#"
        function inc(x) { return x + 1; }
        function double(x) { return 2 * x; }
        function fail(x) { throw x; }
        function invoke(f, g, a, b, x) {
            let v;
            try { v = f(x); } catch (e) { v = e + 100; }
            try { v += g(x); } catch (e) { v += e + 200; }
            const out = [];
            out.push(v);
            out.push(a.m(x));
            out.push(b.m(x));
            out.push(Math.sqrt(x));
            return out.join(',');
        }
        const o = { bias: 4, m(x) { return this.bias + x; } };
        const p = { m: Math.sqrt };
        for (let i = 0; i < 400; ++i) {
            const f = [inc, double, fail, Math.sqrt][i % 4];
            const g = [double, fail, Math.sqrt, inc][i % 4];
            const expected = [28, 227, 112, 13][i % 4];
            if (invoke(f, g, o, p, 9) !== expected + ',13,3,3') throw i;
            if (invoke(g, f, p, o, 9) !== [28, 127, 212, 13][i % 4] + ',3,13,3') throw i;
        }
        'passed'
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        assert!(
            matches!(engine.eval(source, false).unwrap(), Completion::Value(v) if v == "passed"),
            "{tier:?}"
        );
    }
}

#[test]
fn many_live_targets_survive_replacement_exceptions_and_reentry() {
    let source = r#"
        function invoke(table, k, x) { return table[k](x); }
        const table = [], bias = [];
        table.seed = 7;
        function make(n) { return function(x) { return this.seed + n - x; }; }
        for (let i = 0; i < 173; i++) table[i] = make(bias[i] = i);
        for (let i = 0; i < 6000; i++) {
            const k = (i * 31) % table.length;
            if (i % 79 === 0) table[k] = make(bias[k] = -i);
            if (invoke(table, k, i) !== table.seed + bias[k] - i) throw i;
        }
        table[1] = function(x) {
            this.seed = 32;
            this[1] = make(42);
            throw invoke(this, 1, x);
        };
        let caught;
        try { invoke(table, 1, 12); } catch (e) { caught = e; }
        if (caught !== 62 || invoke(table, 1, 0) !== 74) throw 'reentry';
        table[1] = Math.abs;
        if (invoke(table, 1, -9) !== 9) throw 'native';
        'passed'
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        assert!(
            matches!(engine.eval(source, false).unwrap(), Completion::Value(v) if v == "passed"),
            "{tier:?}"
        );
    }
}
