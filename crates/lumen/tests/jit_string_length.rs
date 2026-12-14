//! Hot local length reads must still observe the current receiver on every iteration.
use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn local_length_rechecks_ascii_and_receiver_kind() {
    let src = r#"
        function read(s) { return s.length; }
        function scan(s) {
            let total = 0;
            for (let i = 0; i < s.length; i++) total += s.charCodeAt(i);
            return total;
        }
        const out = [];
        for (let i = 0; i < 500; i++) {
            if (read("abc") !== 3 || scan("abc") !== 294) throw "warmup";
        }
        for (const s of ["", "a\0b", "é", "😀", "\udfff", new String("é😀")]) {
            out.push(read(s), scan(s));
        }
        let s = "a".repeat(120);
        out.push(read(s));
        s += "😀";
        out.push(read(s), read([1,,3]), read({length: "custom"}));
        let hits = 0;
        const obj = {get length() {return ++hits;}};
        out.push(read(obj), read(obj));
        try {read(null)} catch(e) {out.push(e.name);}
        out.join("|")
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        let result = engine.eval(src, false).unwrap();
        assert!(
            matches!(result, Completion::Value(ref v)
            if v == "0|0|3|195|1|233|2|112189|1|57343|3|112422|120|122|3|custom|1|2|TypeError"),
            "{tier:?}"
        );
    }
}
