use lumen::{Completion, Engine};

fn eval(src: &str) -> String {
    let mut engine = Engine::new();
    match engine.eval(src, false).expect("source parses") {
        Completion::Value(v) => v,
        Completion::Throw { name, message } => panic!("uncaught {name}: {message}"),
    }
}

#[test]
fn uri_encode_preserves_reserved_utf8_and_surrogates() {
    assert_eq!(
        eval(
            r#"
            const s = "https://example.com/a b?q=café&t=東京#x-1";
            if (encodeURI(s) !== "https://example.com/a%20b?q=caf%C3%A9&t=%E6%9D%B1%E4%BA%AC#x-1") {
                throw Error('encodeURI ' + encodeURI(s));
            }
            if (encodeURIComponent(s) !== "https%3A%2F%2Fexample.com%2Fa%20b%3Fq%3Dcaf%C3%A9%26t%3D%E6%9D%B1%E4%BA%AC%23x-1") {
                throw Error('encodeURIComponent ' + encodeURIComponent(s));
            }
            if (encodeURIComponent("\u0000\u000f\u0010😀") !== "%00%0F%10%F0%9F%98%80") {
                throw Error('ctrl/emoji ' + encodeURIComponent("\u0000\u000f\u0010😀"));
            }
            if (encodeURIComponent("-_.!~*'()AZaz09") !== "-_.!~*'()AZaz09") {
                throw Error('unescaped');
            }
            if (encodeURIComponent("") !== "") throw Error('empty');
            let err = '';
            try { encodeURIComponent("\ud800"); } catch (e) { err = e.name; }
            if (err !== 'URIError') throw Error('lone high ' + err);
            err = '';
            try { encodeURI("\udc00"); } catch (e) { err = e.name; }
            if (err !== 'URIError') throw Error('lone low ' + err);
            'ok';
            "#
        ),
        "ok"
    );
}
