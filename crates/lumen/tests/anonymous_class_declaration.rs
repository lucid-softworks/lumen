use lumen::{Completion, Engine};

fn check(source: &str, expected: &str) {
    match Engine::new().eval(source, false).unwrap() {
        Completion::Value(value) => assert_eq!(value, expected, "{source}"),
        Completion::Throw { name, message } => panic!("{source}: {name}: {message}"),
    }
}

fn module_outcome(source: &str) -> String {
    match Engine::new()
        .eval_module(source, "/main.js", |_, _| None)
        .unwrap()
    {
        Completion::Value(_) => "ok".into(),
        Completion::Throw { name, .. } => name,
    }
}

#[test]
fn class_declarations_require_a_name() {
    for source in [
        "class {}",
        "class { value = i }",
        "class extends Object {}",
        "{ class {} }",
        "if (true) class {}",
        "label: class {}",
        "function f() { class {} }",
    ] {
        assert!(Engine::new().eval(source, false).is_err(), "{source}");
    }
    check(
        "function t(s) { try { (0, eval)(s); return 'ok'; } catch (e) { return e.name; } }
         [t('class {}'), t('class { value = i }'), t('class extends Object {}')].join()",
        "SyntaxError,SyntaxError,SyntaxError",
    );
    check(
        "try { new Function('class {}'); 'ok' } catch (e) { e.name }",
        "SyntaxError",
    );
}

#[test]
fn anonymous_class_expressions_stay_valid() {
    check("(class {}).name", "");
    check("(class { value = 1 }, typeof class {})", "function");
    check("var C = class {}; C.name", "C");
    check("[class {}][0].name", "");
    check("class A {} A.name", "A");
}

#[test]
fn export_default_allows_an_anonymous_class() {
    assert_eq!(module_outcome("export default class {}"), "ok");
    assert_eq!(module_outcome("export default class { x = 1 }"), "ok");
    assert_eq!(module_outcome("export class A {}"), "ok");
    assert_eq!(module_outcome("export class {}"), "SyntaxError");
}
