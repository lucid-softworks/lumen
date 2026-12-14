//! Repeated exec searches must still publish fresh results and observable state.
use lumen::{bytecode::Tier, Completion, Engine};

fn check(source: &str) {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        let script = format!(
            "function assert(ok) {{ if (!ok) throw Error('assertion failed'); }}
             function run() {{ {source} }} run(); 'passed'"
        );
        match engine.eval(&script, false).unwrap() {
            Completion::Value(v) => assert_eq!(v, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn global_captures_are_fresh_and_keep_legacy_state() {
    check(
        r#"
        const re = /(?<key>[a-z]+)(?:=(\d+))?/dgu;
        const text = "🌍cat=42 dog";
        for (let n = 0; n < 8; n++) {
            const m = re.exec(text);
            assert(m.index === 2 && m.input === text && re.lastIndex === 8);
            assert(m[1] === "cat" && m.groups.key === "cat" && m[2] === "42");
            assert(m.indices.groups.key.join() === "2,5" && m.indices[2].join() === "6,8");
            assert(Object.keys(m).join() === "0,1,2,index,input,groups,indices");
            assert(RegExp.$2 === "42" && RegExp.leftContext === "🌍");
            m[1] = m.groups.key = "changed";
            m.indices.groups.key[0] = 0;
            delete m.index;
            const next = re.exec(text);
            assert(next.index === 9 && next[2] === undefined && next.indices[2] === undefined);
            assert(re.exec(text) === null && re.lastIndex === 0 && RegExp.$1 === "dog");
        }
        "#,
    );
}

#[test]
fn exact_search_offsets_and_program_changes() {
    check(
        r#"
        const a = /(a+)/gy, b = /(b+)/gy, empty = /(?=(a))/g;
        for (let n = 0; n < 8; n++) {
            a.lastIndex = 1;
            assert(a.exec("xaa")[1] === "aa");
            a.lastIndex = 2;
            assert(a.exec("xaa")[1] === "a");
            a.lastIndex = 1;
            assert(a.exec("xbb") === null && a.lastIndex === 0);
            b.lastIndex = 1;
            assert(b.exec("xbb")[1] === "bb");
            assert(empty.exec("aa")[1] === "a" && empty.lastIndex === 0);
        }
        a.lastIndex = { valueOf() { a.compile("(x)", "g"); return 0; } };
        assert(a.exec("xaa")[1] === "x");
        a.lastIndex = 0;
        Object.defineProperty(a, "lastIndex", {writable:false});
        let threw = false;
        try { a.exec("xaa"); } catch (e) { threw = e instanceof TypeError; }
        assert(threw);
        "#,
    );
}

#[test]
fn warmed_capture_elements_detach_on_writes_and_reflection() {
    check(
        r#"
        const input = "blue=52";
        const r = /([a-z]+)=(\d+)(!)?/g;
        function next() { r.lastIndex = 0; return r.exec(input); }
        next();
        const saved = next();
        for (let n=0; n<100; n++) {
            const m = next();
            assert(m !== saved && m.join() === "blue=52,blue,52,");
            assert(Object.hasOwn(m, 3) && m[3] === undefined);
            m[1] = n;
            Object.defineProperty(m, "2", {get(){return 10;}});
            delete m[0];
            m.push("extra");
            m.length = 1;
            assert(saved[0] === input && saved[1] === "blue" && saved[2] === "52");
            assert(saved.length === 4 && saved.index === 0);
        }
        const frozen = Object.freeze(next());
        const fresh = next();
        fresh[1] = "red";
        assert(frozen[1] === "blue" && next()[1] === "blue");
        "#,
    );
}

#[test]
fn integer_string_addition_preserves_aliases_and_coercion() {
    check(
        r#"
        function render(x, s) { return x + s + x; }
        const values = [0, -0, -1, 2147483647, -2147483648, 2147483648,
                        -2147483649, 1.25, NaN, Infinity, -Infinity];
        for (let i=0; i<100; i++) {
            for (const x of values) {
                const s = "\ud800*\udfff";
                const expected = String(x);
                assert(render(x,s) === expected + s + expected);
                assert(s === "\ud800*\udfff");
            }
        }
        let calls = 0;
        assert(render({valueOf(){return ++calls;}}, "a") === "1a2");
        assert(calls === 2);
        "#,
    );
}
