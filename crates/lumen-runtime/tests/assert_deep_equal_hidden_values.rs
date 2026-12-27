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
            const hide = (object, key, value) => Object.defineProperty(object, key, {value});
            const box = (value) => hide(Object(value), "valueOf", () => 0);
            const untouchable = (value) => hide(Object(value), "valueOf", () => { throw Error("own valueOf was called"); });
            const symbol = Symbol("a");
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
            check("hidden buffer length", hide(buffer(1), "byteLength", 1), hide(buffer(1, 2), "byteLength", 1), false);
            check("buffer and object", buffer(1), {}, false);
            check("same buffer", buffer(1, 2), buffer(1, 2), true);
            check("view bytes", view(1), view(2), false);
            check("same view", view(1, 2), view(1, 2), true);

            const slice = (n) => new DataView(buffer(0, n, 0), 1, 1);
            for (const [key, value] of [["byteLength", 0], ["byteOffset", 0], ["buffer", buffer(0, 0, 0)]]) {
                const masked = (n) => hide(slice(n), key, value);
                check(`view with own ${key}`, masked(1), masked(2), false);
                check(`same view with own ${key}`, masked(1), masked(1), true);
            }
            check("same viewed bytes", slice(1), view(1), true);

            check("boxed number", Object(1), Object(2), false);
            check("boxed zero", Object(0), Object(-0), false);
            check("boxed boolean", Object(true), Object(false), false);
            check("boxed bigint", Object(1n), Object(2n), false);
            check("boxed types", Object("1"), Object(1), false);
            check("boxed and object", Object(1), {}, false);
            check("same boxed number", Object(NaN), Object(NaN), true);
            check("same boxed string", Object("a"), Object("a"), true);

            check("boxed number with own valueOf", box(1), box(2), false);
            check("boxed string with own valueOf", box("a"), box("b"), false);
            check("boxed boolean with own valueOf", box(true), box(false), false);
            check("boxed bigint with own valueOf", box(1n), box(2n), false);
            check("boxed symbol with own valueOf", box(Symbol("a")), box(Symbol("a")), false);
            for (const value of [1, "a", true, 1n, symbol]) {
                check(`same boxed ${typeof value} with throwing valueOf`, untouchable(value), untouchable(value), true);
            }
            const tagged = (object, tag) => hide(object, Symbol.toStringTag, tag);
            check("claimed boxed tag", tagged({}, "Number"), tagged({}, "Number"), true);
            check("claimed and real boxed number", tagged({}, "Number"), Object.setPrototypeOf(Object(1), Object.prototype), false);
            check("boxed number with own tag", tagged(Object(1), "X"), tagged(Object(2), "X"), false);
            check("same boxed number with own tag", tagged(Object(1), "X"), tagged(Object(1), "X"), true);

            const numberValueOf = Number.prototype.valueOf;
            Number.prototype.valueOf = () => 0;
            try { check("replaced Number.prototype.valueOf", Object(1), Object(2), false); }
            finally { Number.prototype.valueOf = numberValueOf; }

            if (wrong.length) throw Error(wrong.join("\n"));
            "#,
            "assert_deep_equal_hidden_values.mjs",
        )
        .unwrap();
}
