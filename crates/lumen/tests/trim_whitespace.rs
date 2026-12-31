use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn trim_preserves_next_line_and_removes_js_whitespace() {
    let source = r#"
        const core = "\u0085a\u0085";
        const left = "\uFEFF\u00A0";
        const right = "\u2028\u2029";
        const s = left + core + right;
        if (s.trim() !== core) throw new Error("trim");
        if (s.trimStart() !== core + right) throw new Error("trimStart");
        if (s.trimEnd() !== left + core) throw new Error("trimEnd");
        for (const parse of [parseInt, parseFloat]) {
            if (!Number.isNaN(parse("\u00851"))) throw new Error("accepted NEL");
            if (parse("\uFEFF1") !== 1) throw new Error("rejected BOM");
        }
        "passed"
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(value) => assert_eq!(value, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
