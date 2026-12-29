use lumen::{Completion, Engine};

#[test]
fn escaped_ascii_spans_preserve_controls_and_surrogates() {
    let source = r#"
        for (const s of ['a"b', 'a\\b', '"\\', 'plain', 'x"y\\z\n\t', 'a"b雪😀', 'x"\ud800', 'x"\udc00']) {
            const quoted = JSON.stringify(s);
            if (JSON.parse(quoted) !== s) throw Error(quoted);
        }
        if (JSON.stringify('q"\ud800') !== '"q\\"\\ud800"') throw Error('lone surrogate');
        'passed'
    "#;
    match Engine::new().eval(source, false).unwrap() {
        Completion::Value(value) => assert_eq!(value, "passed"),
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}
