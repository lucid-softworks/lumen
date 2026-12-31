use lumen::{Completion, Engine};

#[test]
fn iso_string_preserves_padding_and_extended_years() {
    let source = r#"
        for (const text of [
            "-271821-04-20T00:00:00.000Z",
            "-000001-12-31T23:59:59.999Z",
            "0000-01-01T00:00:00.000Z",
            "0099-02-03T04:05:06.007Z",
            "2024-02-29T12:34:56.078Z",
            "9999-12-31T23:59:59.999Z",
            "+010000-01-01T00:00:00.000Z",
            "+275760-09-13T00:00:00.000Z"
        ]) {
            const actual = new Date(text).toISOString();
            if (actual !== text) throw new Error(text + " became " + actual);
        }
        "passed"
    "#;
    match Engine::new().eval(source, false).unwrap() {
        Completion::Value(value) => assert_eq!(value, "passed"),
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}
