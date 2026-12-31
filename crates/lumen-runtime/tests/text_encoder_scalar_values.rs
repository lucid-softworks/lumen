use lumen_runtime::{Completion, Runtime};

#[test]
fn text_encoder_encodes_unicode_scalar_values() {
    let mut runtime = Runtime::new();
    let source = r#"
        const encoder = new TextEncoder();
        function same(input, bytes) {
            const actual = [...encoder.encode(input)];
            if (String(actual) !== String(bytes)) throw new Error("unexpected UTF-8: " + actual);
        }
        same("ASCII", [65, 83, 67, 73, 73]);
        same("é", [195, 169]);
        same("\uD800", [239, 191, 189]);
        same("a\uDC00b", [97, 239, 191, 189, 98]);
        same("\uD83D\uDE00", [240, 159, 152, 128]);
        // A valid Unicode scalar in the engine's surrogate-escape range must
        // not be mistaken for an unpaired code unit.
        same("\u{10F900}", [244, 143, 164, 128]);
        same({ toString() { return "\uD800"; } }, [239, 191, 189]);
        same(undefined, []);
        same(null, [110, 117, 108, 108]);
        let error;
        try { encoder.encode(Symbol("test")); } catch (e) { error = e; }
        if (!(error instanceof TypeError)) throw new Error("expected Symbol conversion to fail");
    "#;
    if let Completion::Throw { name, message } = runtime.eval(source).expect("source parses") {
        panic!("{name}: {message}");
    }
}
