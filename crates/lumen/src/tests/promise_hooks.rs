use crate::bytecode::Tier;
use crate::interpreter::{Interp, PromiseHooks};
use crate::value::Value;
use crate::{Completion, Engine};

fn install_hooks(interp: &mut Interp, _: Value, args: &[Value]) -> Result<Value, Value> {
    let hooks = args.first().cloned().unwrap_or(Value::Undefined);
    let hooks = PromiseHooks {
        init: interp.member_get(&hooks, "init")?,
        before: interp.member_get(&hooks, "before")?,
        after: interp.member_get(&hooks, "after")?,
        resolve: interp.member_get(&hooks, "settled")?,
    };
    interp.set_promise_hooks(hooks);
    Ok(Value::Undefined)
}

fn engine(tier: Tier) -> Engine {
    let mut engine = Engine::new();
    engine.set_tier(tier);
    engine.set_tier_threshold(0);
    let global = engine.interp.global.clone();
    engine
        .interp
        .def_method(&global, "installHooks", 1, install_hooks);
    engine
}

fn eval(engine: &mut Engine, source: &str) -> String {
    match engine.eval(source, false).expect("parse") {
        Completion::Value(value) => value,
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}

const SCENARIOS: &str = include_str!("fixtures/promise_hooks.js");
const EXPECTED: &str = include_str!("fixtures/promise_hooks.expected.txt");

#[test]
fn lifecycle_traces_match_node_on_every_tier() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = engine(tier);
        eval(&mut engine, SCENARIOS);
        let names = eval(&mut engine, "Object.keys(scenarios).join(',')");
        let mut actual = String::new();
        for name in names.split(',') {
            eval(&mut engine, &format!("runScenario('{name}')"));
            actual.push_str(&eval(&mut engine, &format!("report('{name}')")));
            actual.push('\n');
        }
        assert_eq!(actual, EXPECTED.replace("\r\n", "\n"), "{tier:?}");
    }
}

#[test]
fn node_reference_still_matches_saved_trace() {
    let driver = format!(
        r#"
        globalThis.installHooks = (hooks) => require('node:v8').promiseHooks.createHook(hooks);
        {SCENARIOS}
        const names = Object.keys(scenarios);
        function step() {{
            const name = names.shift();
            if (name === undefined) return;
            runScenario(name);
            setImmediate(() => {{ console.log(report(name)); step(); }});
        }}
        step();
        "#,
    );
    let output = match std::process::Command::new("node")
        .args(["-e", &driver])
        .output()
    {
        Ok(output) => output,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("Node.js unavailable; saved reference trace tested separately");
            return;
        }
        Err(error) => panic!("cannot run Node.js: {error}"),
    };
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().replace("\r\n", "\n"),
        EXPECTED.replace("\r\n", "\n")
    );
}

#[test]
fn subclass_identity_parentage_and_reentrant_hooks() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = engine(tier);
        let result = eval(
            &mut engine,
            r#"
            var created = [], parents = [], events = [], nested = false;
            installHooks({
                init(promise, parent) {
                    created.push(promise);
                    parents.push(parent);
                    if (!nested) {
                        nested = true;
                        Promise.resolve('nested');
                    }
                },
                before(promise) { events.push('before'); },
                after(promise) { events.push('after'); },
            });
            class Derived extends Promise {}
            var first = new Derived(resolve => resolve(1));
            var second = first.then(() => { throw new Error('expected'); });
            second.catch(() => {});
            created[0] === first && created[2] === second && parents[2] === first;
        "#,
        );
        assert_eq!(result, "true", "{tier:?}");
        assert_eq!(
            eval(&mut engine, "events.join(',')"),
            "before,after,before,after"
        );
    }
}

#[test]
fn hook_errors_do_not_replace_reaction_results_or_skip_after() {
    let mut engine = engine(Tier::Jit);
    eval(
        &mut engine,
        r#"
        var events = [];
        installHooks({
            before() { events.push('before'); throw 'hook error'; },
            after() { events.push('after'); },
        });
        Promise.resolve(1).then(value => { events.push(value); });
    "#,
    );
    assert_eq!(eval(&mut engine, "events.join(',')"), "before,1,after");
    let errors = engine.interp.take_promise_hook_errors();
    assert_eq!(errors.len(), 1);
    assert!(matches!(&errors[0], Value::Str(error) if &**error == "hook error"));
    assert!(engine.interp.take_promise_hook_errors().is_empty());
}

#[test]
fn destruction_tracking_does_not_retain_promises_or_run_js_in_gc() {
    let mut engine = engine(Tier::Interp);
    let promise = engine.interp.new_promise();
    let context = Value::Obj(engine.interp.new_object());
    engine
        .interp
        .set_promise_observer_data(&promise, context.clone());
    let object = context.as_obj().unwrap();
    engine
        .interp
        .member_set(&context, "promise", promise.clone())
        .ok()
        .unwrap();
    assert!(engine.interp.track_promise_destruction(&promise, 7.0));
    assert!(engine.interp.track_promise_destruction(&promise, 8.0));
    let weak = std::rc::Rc::downgrade(object);
    drop(context);
    drop(promise);

    engine.interp.gc_collect();

    assert!(
        weak.upgrade().is_none(),
        "promise-owned metadata cycle survived"
    );
    assert_eq!(engine.interp.take_destroyed_promises(), [8.0]);
    assert!(engine.interp.take_destroyed_promises().is_empty());
}
