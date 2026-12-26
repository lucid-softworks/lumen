#![cfg(feature = "embed")]

use lumen::{embed::Value, Completion, Engine};

#[test]
fn resolver_is_opt_in_and_bound_to_each_module() {
    let mut engine = Engine::new();
    engine
        .eval_module(
            "globalThis.before = typeof import.meta.resolve",
            "first",
            |_, _| None,
        )
        .unwrap();
    engine
        .ctx()
        .set_import_meta_resolver_for_host(|ctx, base, args| {
            let spec = ctx.coerce_string(&args[0])?;
            Ok(Value::str(format!("{base}/{spec}")))
        });
    let completion = engine.eval_module(
        "import {resolve} from 'dep';
         globalThis.answer = [before, resolve('x'), import.meta.resolve('y'), resolve.length].join('|');",
        "root",
        |_, _| Some(("child".into(), "export const resolve = import.meta.resolve; import.meta.url = 'changed';".into())),
    ).unwrap();
    assert!(matches!(completion, Completion::Value(_)));
    assert!(
        matches!(engine.eval("answer", false).unwrap(), Completion::Value(s) if s == "undefined|child/x|root/y|1")
    );
}
