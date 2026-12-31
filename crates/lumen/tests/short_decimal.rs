use lumen::{Completion, Engine};

#[test]
fn decimal_strings_keep_number_and_parse_int_semantics() {
    let source = r#"
        function same(actual, expected) {
            if (!Object.is(actual, expected)) throw Error(String(actual));
        }
        for (const [s, value] of [
            ["0", 0], ["-0", -0], ["0000123", 123], [" 42 ", 42],
            ["999999999999999", 999999999999999],
            ["9007199254740993", 9007199254740992],
            ["0xff", 255], ["１２", NaN]
        ]) {
            same(Number(s), value);
            same(s * 1, value);
            same(parseInt(s), value);
        }
        same(Number(""), 0);
        same(parseInt(""), NaN);
        same(Number("1e2"), 100);
        same(parseInt("1e2", 10), 1);
        same(parseInt("123px", 10), 123);
        same(parseInt("10", 2), 2);
        same(parseInt("10", {valueOf() { return 16; }}), 16);
        "passed"
    "#;
    match Engine::new().eval(source, false).unwrap() {
        Completion::Value(value) => assert_eq!(value, "passed"),
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}
