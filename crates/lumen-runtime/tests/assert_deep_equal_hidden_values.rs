use lumen_runtime::Runtime;

#[test]
fn deep_equality_compares_values_outside_enumerable_keys() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert";
            import {isDeepStrictEqual} from "node:util";

            const passes = (compare, a, b) => {
                try { compare(a, b); return true; }
                catch (e) { if (e.code === "ERR_ASSERTION") return false; throw e; }
            };
            const wrong = [];
            // `loose` is the deepEqual result where it differs from the strict one.
            const check = (label, a, b, strict, loose = strict) => {
                for (const [name, actual, expected] of [
                    ["deepStrictEqual", passes(assert.deepStrictEqual, a, b), strict],
                    ["notDeepStrictEqual", passes(assert.notDeepStrictEqual, a, b), !strict],
                    ["strict.deepEqual", passes(assert.strict.deepEqual, a, b), strict],
                    ["isDeepStrictEqual", isDeepStrictEqual(a, b), strict],
                    ["deepEqual", passes(assert.deepEqual, a, b), loose],
                    ["notDeepEqual", passes(assert.notDeepEqual, a, b), !loose],
                ]) if (actual !== expected) wrong.push(`${label}: ${name}`);
            };
            const error = (message, cause) => new Error(message, {cause});
            const buffer = (...bytes) => new Uint8Array(bytes).buffer;
            const view = (...bytes) => new DataView(buffer(...bytes));
            const shared = {x: 1};
            const cycle = () => { const o = {}; o.error = error("a", o); return o; };

            check("message", new Error("a"), new Error("b"), false);
            check("nested message", {e: [new Error("a")]}, {e: [new Error("b")]}, false);
            check("name", Object.defineProperty(new Error("a"), "name", {value: "X"}), new Error("a"), false);
            check("error type", new TypeError("a"), new Error("a"), false);
            check("error and object", new Error("a"), {}, false);
            check("cause", error("a", 1), error("a", 2), false);
            check("cause type", error("a", 1), error("a", "1"), false, true);
            check("missing cause", error("a", undefined), new Error("a"), false);
            check("errors", new AggregateError([1], "a"), new AggregateError([2], "a"), false);
            check("own property", Object.assign(new Error("a"), {code: 1}), Object.assign(new Error("a"), {code: 2}), false);
            check("same error", new TypeError("a"), new TypeError("a"), true);
            check("same own property", Object.assign(new Error("a"), {code: 1}), Object.assign(new Error("a"), {code: 1}), true);
            check("same cause", error("a", {x: 1}), error("a", {x: 1}), true);
            check("same errors", new AggregateError([error("a", 1)], "a"), new AggregateError([error("a", 1)], "a"), true);
            check("shared cause", [shared, error("a", shared)], [{x: 1}, error("a", {x: 1})], true);
            check("cyclic cause", cycle(), cycle(), true);

            check("buffer bytes", buffer(1), buffer(2), false);
            check("buffer length", buffer(1), buffer(1, 2), false);
            check("buffer and object", buffer(1), {}, false);
            check("same buffer", buffer(1, 2), buffer(1, 2), true);
            check("view bytes", view(1), view(2), false);
            check("same view", view(1, 2), view(1, 2), true);

            check("boxed number", Object(1), Object(2), false);
            check("boxed zero", Object(0), Object(-0), false);
            check("boxed boolean", Object(true), Object(false), false);
            check("boxed bigint", Object(1n), Object(2n), false);
            check("boxed types", Object("1"), Object(1), false);
            check("boxed and object", Object(1), {}, false);
            check("same boxed number", Object(NaN), Object(NaN), true);
            check("same boxed string", Object("a"), Object("a"), true);

            if (wrong.length) throw Error(wrong.join("\n"));
            "#,
            "assert_deep_equal_hidden_values.mjs",
        )
        .unwrap();
}
