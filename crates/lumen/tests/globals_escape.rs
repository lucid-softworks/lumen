use lumen::{Completion, Engine};

fn eval(src: &str) -> String {
    let mut engine = Engine::new();
    match engine.eval(src, false).expect("source parses") {
        Completion::Value(v) => v,
        Completion::Throw { name, message } => panic!("uncaught {name}: {message}"),
    }
}

#[test]
fn escape_formats_latin1_bmp_and_surrogates() {
    assert_eq!(
        eval(
            r#"
            const kept = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789@*_+-./";
            if (escape(kept) !== kept) throw Error('kept ' + escape(kept));
            if (escape("\x00\x0f \xe9\xff") !== "%00%0F%20%E9%FF") {
                throw Error('latin1 ' + escape("\x00\x0f \xe9\xff"));
            }
            if (escape("\u0100東\ud800😀") !== "%u0100%u6771%uD800%uD83D%uDE00") {
                throw Error('bmp/surrogates ' + escape("\u0100東\ud800😀"));
            }
            if (escape("") !== "") throw Error('empty');
            const sample = kept + "\x00\x0f \xe9\xff\u0100東\ud800\udc00😀";
            if (unescape(escape(sample)) !== sample) throw Error('roundtrip');
            'ok';
            "#
        ),
        "ok"
    );
}
