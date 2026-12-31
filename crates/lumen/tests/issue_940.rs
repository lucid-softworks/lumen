use lumen::{bytecode::Tier, Completion, Engine};

fn check(source: &str, expected: &str) {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).expect("parse") {
            Completion::Value(v) => assert_eq!(v, expected, "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn array_of_enforces_final_length_write_after_defining_elements() {
    check(
        r#"
        const view = new Uint8Array(1);
        function C(){return view;}
        let error;
        try { Array.of.call(C, 298); } catch(e) {error = e.name;}
        [error, view[0]].join(',')
    "#,
        "TypeError,42",
    );
    check(
        r#"
        const events = [];
        function C() { return new Proxy({}, {
            defineProperty(t,k,d) { events.push('define:'+k); return Reflect.defineProperty(t,k,d); },
            set(t,k,v) {events.push('set:'+k); return false;}
        }); }
        try { Array.of.call(C, 7); } catch(e) {events.push(e.name);}
        events.join(',')
    "#,
        "define:0,set:length,TypeError",
    );
}
