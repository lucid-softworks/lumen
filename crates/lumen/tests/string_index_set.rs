use lumen::{bytecode::Tier, Completion, Engine};

fn check(tier: Tier) {
    let source = r#"
        let log = '';
        function sloppy(s, k, v) { s[k] = v; }
        function strict(s, k, v) { 'use strict'; s[k] = v; }
        const setter = { configurable: true, set(v) { 'use strict'; log += v + typeof this + ';'; } };
        Object.defineProperty(Object.prototype, '1', setter);
        Object.defineProperty(String.prototype, '01', setter);
        try {
            sloppy('ab', 1, 'A');
            try { strict('😀', 1, 'B'); } catch (e) { log += e.name + ';'; }
            strict('a', 1, 'C');
            sloppy(3, 1, 'D');
            strict('ab', '01', 'E');
        } finally {
            delete Object.prototype[1];
            delete String.prototype['01'];
        }
        log
    "#;
    let mut engine = Engine::new();
    engine.set_tier(tier);
    engine.set_tier_threshold(0);
    match engine.eval(source, false).unwrap() {
        Completion::Value(value) => {
            assert_eq!(value, "TypeError;Cstring;Dnumber;Estring;", "{tier:?}")
        }
        Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
    }
}

#[test]
fn string_index_set_interp() {
    check(Tier::Interp);
}

#[test]
fn string_index_set_bytecode() {
    check(Tier::Bytecode);
}

#[test]
fn string_index_set_jit() {
    check(Tier::Jit);
}
