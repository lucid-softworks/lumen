#![cfg(unix)]

#[test]
fn raw_json_modules_preserve_scalar_values_across_tiers() {
    let root = std::env::temp_dir().join(format!("lumen-json-modules-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let scalar = '\u{10ffff}';
    // Seed the real scalar bytes outside the JS engine, including a property name.
    let json = format!(
        r#"{{"value":"{scalar}","url":"http://e.com/{scalar}","{scalar}":"property","escaped":"\udbff\udfff","lone":"\udfff","ordinary":"é"}}"#
    );
    assert_eq!(json.matches(scalar).count(), 3);
    std::fs::write(root.join("raw.json"), &json).unwrap();
    std::fs::write(root.join("hooked.json"), &json).unwrap();
    std::fs::write(root.join("dynamic.json"), &json).unwrap();
    std::fs::write(root.join("bom.json"), format!("\u{feff}{json}")).unwrap();
    std::fs::write(root.join("invalid.json"), b"{\"value\":\"\xff\"}").unwrap();
    std::fs::write(root.join("malformed.json"), b"{oops").unwrap();
    for name in [
        "hook-default.json",
        "hook-string.json",
        "hook-bytes.json",
        "hook-lone.json",
        "hook-malformed.json",
        "hook-cjs-string.json",
        "hook-cjs-bytes.json",
    ] {
        std::fs::write(root.join(name), &json).unwrap();
    }
    for (name, source) in [
        ("test.cjs", include_str!("fixtures/json_module_scalars.cjs")),
        ("test.mjs", include_str!("fixtures/json_module_scalars.mjs")),
        (
            "hooks.cjs",
            include_str!("fixtures/json_module_hook_scalars.cjs"),
        ),
        // CJS retains strict file decoding and does not strip BOM (neither
        // behavior is changed by this narrowly scoped scalar fix).
        (
            "strict.cjs",
            r#"const assert = require("node:assert/strict");
            assert.throws(() => require("./bom.json"), SyntaxError);
            assert.throws(() => require("./invalid.json"), Error);"#,
        ),
        // Lumen also supports plain JSON imports, unlike Node. This exercises
        // the separate runtime ESM wrapper without import attributes.
        (
            "plain.mjs",
            r#"import config from "./raw.json";
            import assert from "node:assert/strict";
            assert.equal(config.value, "\u{10ffff}");
            assert.equal(config["\u{10ffff}"], "property");"#,
        ),
    ] {
        let script = root.join(name);
        std::fs::write(&script, source).unwrap();
        for tier in ["interp", "bytecode", "jit"] {
            let output = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
                .arg(format!("--tier={tier}"))
                .arg("--tier-threshold=0")
                .arg(&script)
                .output()
                .unwrap();
            assert!(output.status.success(), "{name} tier={tier}: {output:?}");
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}
