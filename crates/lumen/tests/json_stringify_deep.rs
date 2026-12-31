use lumen::{Completion, Engine};

fn eval(src: &str) -> String {
    let mut engine = Engine::new();
    match engine.eval(src, false).expect("source parses") {
        Completion::Value(v) => v,
        Completion::Throw { name, message } => panic!("uncaught {name}: {message}"),
    }
}

#[test]
fn stringify_deeply_nested_acyclic_arrays() {
    assert_eq!(
        eval(
            r#"
            let v = 0;
            for (let i = 0; i < 32000; i++) v = [v];
            const s = JSON.stringify(v);
            `${s.length}:${s.slice(0, 4)}:${s.slice(-4)}`;
            "#
        ),
        "64001:[[[[:]]]]"
    );
}

#[test]
fn stringify_deeply_nested_acyclic_objects() {
    assert_eq!(
        eval(
            r#"
            let v = 1;
            for (let i = 0; i < 32000; i++) v = { a: v };
            const s = JSON.stringify(v);
            // Each level adds `{"a":` (5) and `}` (1) => 6 * 32000 + 1 = 192001
            `${s.length}:${s.slice(0, 10)}:${s.slice(-4)}`;
            "#
        ),
        "192001:{\"a\":{\"a\"::}}}}"
    );
}

#[test]
fn stringify_deep_nesting_with_space_and_replacer() {
    assert_eq!(
        eval(
            r#"
            // Deep object with omitted properties, space indentation, and array/function replacers.
            let v = { keep: 7, drop: undefined, fn: () => {}, sym: Symbol("x") };
            for (let i = 0; i < 400; i++) {
                v = { drop: undefined, next: v, extra: () => {} };
            }
            const formatted = JSON.stringify(v, null, 2);
            const lines = formatted.split("\n");
            // 400 outer `{` + `"next": {` lines, inner `"keep": 7`, closing braces.
            const withArrayReplacer = JSON.stringify(v, ["next", "keep"]);
            const withFnReplacer = JSON.stringify(v, (k, val) => (k === "keep" ? val * 2 : val));
            `${lines[1]}|${lines[lines.length - 1]}|${withArrayReplacer.includes('"keep":7')}|${withFnReplacer.includes('"keep":14')}|${!withArrayReplacer.includes("drop")}`;
            "#
        ),
        "  \"next\": {|}|true|true|true"
    );
}

#[test]
fn stringify_deep_circular_reference_throws_type_error() {
    assert_eq!(
        eval(
            r#"
            const leaf = [];
            let v = leaf;
            for (let i = 0; i < 5000; i++) v = [v];
            leaf.push(v);
            try {
                JSON.stringify(v);
                "no-error";
            } catch (e) {
                e.name;
            }
            "#
        ),
        "TypeError"
    );
}

#[test]
fn stringify_deep_edge_cases_tojson_proxy_rawjson_wrappers() {
    assert_eq!(
        eval(
            r#"
            let v = [
                undefined,
                Symbol("s"),
                () => {},
                new Number(42),
                new String("hi"),
                new Boolean(false),
                JSON.rawJSON("12345678901234567890"),
                { toJSON() { return { ok: true }; } },
                new Proxy({ p: 1, hidden: undefined }, {}),
            ];
            for (let i = 0; i < 200; i++) v = [v];
            const s = JSON.stringify(v);
            const inner = s.slice(200, -200);
            inner;
            "#
        ),
        r#"[null,null,null,42,"hi",false,12345678901234567890,{"ok":true},{"p":1}]"#
    );
}

#[test]
fn stringify_recursive_tojson_throws_catchable_range_error() {
    // Debug builds need extra thread stack to reach MAX_EVAL_DEPTH = 1500 through nested calls.
    let result = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            eval(
                r#"
                const bad = {
                    toJSON() {
                        return JSON.stringify(this);
                    }
                };
                try {
                    JSON.stringify(bad);
                    "no-error";
                } catch (e) {
                    e.name;
                }
                "#,
            )
        })
        .expect("spawn test thread")
        .join()
        .expect("test thread completed");
    assert_eq!(result, "RangeError");
}
