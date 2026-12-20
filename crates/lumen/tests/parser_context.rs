use lumen::{Completion, Engine};

fn check(source: &str, expected: &str) {
    match Engine::new().eval(source, false).unwrap() {
        Completion::Value(value) => assert_eq!(value, expected, "{source}"),
        Completion::Throw { name, message } => panic!("{source}: {name}: {message}"),
    }
}

#[test]
fn function_bodies_allow_in_inside_for_initializers() {
    check(
        "for (var f = function (e) { return 'x' in e; };;) { f({x:1}); break; }",
        "true",
    );
    check(
        "for (let f = e => { return 'x' in e; };;) { f({}); break; }",
        "false",
    );
}

#[test]
fn control_heads_can_be_followed_by_regexp_statements() {
    check(
        "var n = 0, i = 0;
         if ((1)) /a/.test('a') && n++;
         while (i++ < 1) /a/.test('a') && n++;
         for (i = 0; i < 1; i++) /a/.test('a') && n++;
         with ({s:'a'}) /a/.test(s) && n++;
         n",
        "4",
    );
    check("var o = {if() { return 8; }}; o.if() / (4) / 2", "1");
}

#[test]
fn postfix_updates_allow_division() {
    check("var c = [0, 0], u = 10; [c[u++/5>>2], u].join(' ')", "0 11");
    check("var u = 1; u--/2/1", "0.5");
    check("var o = {if: 8}; o.if++ / 2", "4");
    check("var x = 0; x\n++/a/.lastIndex", "1");
}

#[test]
fn trailing_comma_after_object_spread_is_only_valid_in_literals() {
    for source in [
        "var r; ({...r,} = {a:1});",
        "var a, r; ({a, ...r,} = {a:1});",
        "var r; for ({...r,} of []) {}",
    ] {
        assert!(Engine::new().eval(source, false).is_err(), "{source}");
    }
    check("var r = {a:1}; ({...r,}).a", "1");
    check("var r; ({...r} = {a:1}); r.a", "1");
}
