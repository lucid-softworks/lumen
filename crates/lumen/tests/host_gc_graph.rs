use lumen::{bytecode::Tier, embed::WeakObject, Completion, Engine};
use std::rc::Rc;

fn eval(engine: &mut Engine, source: &str) -> String {
    match engine.eval(source, false).unwrap() {
        Completion::Value(value) => value,
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}

#[test]
fn native_components_retain_members_only_while_reachable() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        eval(
            &mut engine,
            "var a = {answer: 42}, b = {}; a.self = a; b.self = b;",
        );
        let global = engine.ctx().global_this();
        let a = WeakObject::new(&engine.ctx().member_get(&global, "a").ok().unwrap()).unwrap();
        let b = WeakObject::new(&engine.ctx().member_get(&global, "b").ok().unwrap()).unwrap();
        let members = [a.clone(), b.clone()];
        engine.ctx().set_gc_groups_for_host(
            &global,
            Rc::new(move || vec![members.iter().filter_map(WeakObject::upgrade).collect()]),
        );
        eval(&mut engine, "a = null;");
        engine.ctx().collect_garbage_for_host();
        assert!(a.upgrade().is_some(), "{tier:?}: reachable native edge");
        eval(&mut engine, "b = null;");
        engine.ctx().collect_garbage_for_host();
        assert!(
            a.upgrade().is_none() && b.upgrade().is_none(),
            "{tier:?}: native cycle"
        );
    }
}

#[test]
fn host_html_dda_conversions_follow_only_the_exposed_callable() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        eval(
            &mut engine,
            "var target = x => x + 1, all = new Proxy(target, {});",
        );
        let global = engine.ctx().global_this();
        assert!(!engine.ctx().mark_html_dda_for_host(&global));
        let all = engine.ctx().member_get(&global, "all").ok().unwrap();
        let weak = WeakObject::new(&all).unwrap();
        assert!(engine.ctx().mark_html_dda_for_host(&all));
        assert!(engine.ctx().mark_html_dda_for_host(&all));
        drop(all);
        engine.ctx().collect_garbage_for_host();
        assert_eq!(
            eval(
                &mut engine,
                r#"
                function check(x) {
                    return !x && !Boolean(x) && typeof x === "undefined" &&
                        x == null && undefined == x && x !== null &&
                        x !== undefined && x(41) === 42;
                }
                check(all) && !!target && typeof target === "function"
            "#
            ),
            "true",
            "{tier:?}"
        );
        eval(&mut engine, "all = null;");
        engine.ctx().collect_garbage_for_host();
        assert!(
            weak.upgrade().is_none(),
            "{tier:?}: HTMLDDA must not root the object"
        );
    }
}
