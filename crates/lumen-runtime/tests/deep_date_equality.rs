use lumen_runtime::Runtime;

#[test]
fn deep_equality_ignores_shadowed_date_get_time() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert";
            import { isDeepStrictEqual } from "node:util";

            const date = ms => Object.defineProperty(new Date(ms), "getTime", { value: () => 0 });
            const a = date(1), b = date(2);
            assert.throws(() => assert.deepStrictEqual(a, b), { code: "ERR_ASSERTION" });
            assert.throws(() => assert.deepEqual(a, b), { code: "ERR_ASSERTION" });
            assert.strictEqual(isDeepStrictEqual(a, b), false);

            const same = Object.defineProperty(new Date(1), "getTime", {
                get() { throw Error("getTime was read"); }
            });
            assert.deepStrictEqual(a, same);
            assert.deepEqual(a, same);
            assert.strictEqual(isDeepStrictEqual(a, same), true);
            assert.strictEqual(isDeepStrictEqual({ date: a }, { date: b }), false);
            "#,
            "deep_date_equality.mjs",
        )
        .unwrap();
}
