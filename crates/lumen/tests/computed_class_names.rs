use lumen::{bytecode::Tier, Completion, Engine};

const CASES: &[(&str, &str)] = &[
    (
        r#"
        const sym = Symbol("tag");
        let log = [];
        const key = { [Symbol.toPrimitive](hint) {
            log.push(hint);
            return log.length === 1 ? sym : "other";
        }};
        function make(k) { return { [k]: class {
            static seen = (log.push(this.name), this.name);
            static name = "changed";
        } }; }
        const obj = make(key);
        [log.join(","), obj[sym].seen, obj[sym].name, "other" in obj].join("|")
        "#,
        "string,[tag]|[tag]|changed|false",
    ),
    (
        r#"
        let parent;
        function make(key) { return { [key]: (class extends (parent = [class {}][0]) {
            static seen = this.name;
            static { this.nameBeforeDelete = this.name; delete this.name; }
        }) }[key]; }
        const c = make("outer");
        [parent.name, c.seen, c.nameBeforeDelete, Object.hasOwn(c, "name")].join("|")
        "#,
        "|outer|outer|false",
    ),
    (
        r#"
        let started = false;
        const fail = { [Symbol.toPrimitive]() { throw 7; } };
        try { ({ [fail]: class { static { started = true; } } }); }
        catch (err) { if (err !== 7) throw err; }
        const k = Symbol();
        const o = {
            [k]: class { static seen = this.name; },
            ["alias"]: class Named { static seen = this.name; },
            ["empty"]: class { static name = ""; }
        };
        [started, o[k].seen, o.alias.seen, o.empty.name].join("|")
        "#,
        "false||Named|",
    ),
];

#[test]
fn object_literal_class_names_are_visible_during_initialization() {
    let mut failures = Vec::new();
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        for (index, (source, expected)) in CASES.iter().enumerate() {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(0);
            match engine.eval(source, false).unwrap() {
                Completion::Value(v) if v == *expected => {}
                Completion::Value(v) => {
                    failures.push(format!("{tier:?} case {index}: {v:?} != {expected:?}"))
                }
                Completion::Throw { name, message } => {
                    failures.push(format!("{tier:?} case {index}: {name}: {message}"))
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
