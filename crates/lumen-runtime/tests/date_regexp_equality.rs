use lumen_runtime::Runtime;

#[test]
fn date_regexp_equality() {
    let source = r#"
        import util from "node:util";
        import assert from "node:assert";
        function check(a, b, expected) {
            if (util.isDeepStrictEqual(a, b) !== expected) throw Error("util mismatch");
            for (const compare of [assert.deepEqual, assert.deepStrictEqual]) {
                let equal = true;
                try { compare(a, b); } catch (e) {
                    if (e.code !== "ERR_ASSERTION") throw e;
                    equal = false;
                }
                if (equal !== expected) throw Error("assert mismatch");
            }
        }
        const pattern = /a/g;
        pattern.lastIndex = 1;
        check(pattern, /a/g, false);
        check(Object.assign(/a/, { n: 1 }), /a/, false);
        check(Object.assign(new Date(0), { n: 1 }), new Date(0), false);
        check(new Date(0), new Date(1), false);
        check(new Date(NaN), new Date(NaN), true);
        check(/a/g, /a/i, false);
        const a = new Date(0), b = new Date(0);
        a.self = a;
        b.self = b;
        check(a, b, true);
    "#;
    Runtime::new()
        .eval_module(source, "date_regexp_equality.mjs")
        .unwrap();
}
