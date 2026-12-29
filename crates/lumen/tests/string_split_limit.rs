use lumen::{Completion, Engine};

#[test]
fn split_limit_counts_pieces_and_preserves_empty_fields() {
    let source = r#"
        function check(input, separator, limit, expected) {
            const parts = input.split(separator, limit);
            if (JSON.stringify(parts) !== JSON.stringify(expected)) throw Error(JSON.stringify(parts));
        }
        check("a,,b,", ",", 2, ["a", ""]);
        check("a,,b,", ",", 4, ["a", "", "b", ""]);
        check("a::b::c", "::", 2, ["a", "b"]);
        check("a雪b雪c", "雪", 1, ["a"]);
        check("😀x", "", 1, ["\ud83d"]);
        check("a😀b😀c", "\ude00", 2, ["a\ud83d", "b\ud83d"]);
        let calls = 0;
        check("a,b", { toString() { calls++; return ","; } }, 0, []);
        if (calls !== 1) throw Error("missing separator coercion");
        "passed"
    "#;
    match Engine::new().eval(source, false).unwrap() {
        Completion::Value(value) => assert_eq!(value, "passed"),
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}
