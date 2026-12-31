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
fn typed_array_elements_are_written() {
    check(
        r#"
        const bytes = new Uint8Array([1, 2]);
        bytes.extra = "x";
        const view = new Uint8Array(new Uint8Array([1, 2, 3, 4]).buffer, 1, 2);
        JSON.stringify([bytes, { a: new Float64Array([1.5, NaN]) }, view, new Int8Array(0)]);
        "#,
        r#"[{"0":1,"1":2,"extra":"x"},{"a":{"0":1.5,"1":null}},{"0":2,"1":3},{}]"#,
    );
}

#[test]
fn replacer_and_indent_apply_to_elements() {
    check(
        r#"
        const bytes = new Uint8Array([1, 2]);
        [
            JSON.stringify(bytes, (key, value) => (key === "0" ? undefined : value)),
            JSON.stringify(bytes, ["1"]),
            JSON.stringify(bytes, null, 1),
        ].join();
        "#,
        "{\"1\":2},{\"1\":2},{\n \"0\": 1,\n \"1\": 2\n}",
    );
}

#[test]
fn elements_removed_while_writing_are_omitted() {
    check(
        r#"
        const buffer = new ArrayBuffer(3, { maxByteLength: 3 });
        const bytes = new Uint8Array(buffer);
        JSON.stringify(bytes, (key, value) => {
            if (key === "0") buffer.resize(2);
            return value;
        });
        "#,
        r#"{"0":0,"1":0}"#,
    );
}

#[test]
fn bigint_elements_throw() {
    check(
        r#"
        let result;
        try {
            result = JSON.stringify(new BigInt64Array([1n]));
        } catch (error) {
            result = error.name;
        }
        result;
        "#,
        "TypeError",
    );
}
