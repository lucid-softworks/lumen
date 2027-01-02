use lumen_runtime::Runtime;

// The same script passes in Node.js 26.15.1.
#[test]
fn assert_partial_and_nan() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert";
            const passes = (method, a, b) => {
                try { assert[method](a, b); return true; } catch (e) { if (e.code !== "ERR_ASSERTION") throw e; return false; }
            };
            const expectAll = (method, expected, pairs) => pairs.forEach(([a, b], i) => {
                if (passes(method, a, b) !== expected) throw Error(`${method} case ${i} should ${expected ? "pass" : "fail"}`);
            });

            const shared = { a: 1 };
            expectAll("partialDeepStrictEqual", true, [
                [[1, 2, 3], [1, 3]],
                [[1, 2, 3], []],
                [[{ a: 1, b: 2 }, { c: 3 }], [{ c: 3 }]],
                [[[1, 2], [3]], [[2]]],
                [[1, , 3], [, 3]],
                [new Set([1, { a: 1, b: 1 }]), new Set([{ a: 1 }])],
                [new Map([[1, { a: 1, b: 2 }], [3, 4]]), new Map([[1, { b: 2 }]])],
                [new Map([[{ a: 1 }, 1]]), new Map([[{ a: 1 }, 1]])],
                [new Uint8Array([1, 2, 3]), new Uint8Array([1, 3])],
                [new Date(0), new Date(0)],
            ]);
            expectAll("partialDeepStrictEqual", false, [
                [[1, 2, 3], [3, 1]],
                [[1, 2, 3], [1, 1]],
                [[1, 2], { 0: 1 }],
                [{ 0: 1 }, [1]],
                [new Set([1, 2]), new Set([3])],
                [new Set([1]), new Set([1, 2])],
                [new Set([{ a: 1 }, 2]), new Set([{ a: 1 }, { a: 1 }])],
                [new Map([[1, 2]]), new Map([[1, 3]])],
                [new Date(0), new Date(1)],
                [/a/, /b/],
                [Object(1), Object(2)],
                [new WeakSet(), new WeakSet()],
                [{ [Symbol.iterator]: 1 }, { [Symbol.iterator]: 2 }],
                // A rejected pair must be rejected again when it comes back.
                [{ x: [{ a: 2 }], y: [{ a: 2 }] }, { x: [shared], y: [shared] }],
            ]);
            // Only canonical indices are items. Other numeric keys are compared like any property.
            for (const key of ["01", "4294967295"]) {
                const array = (value) => Object.assign([], { [key]: value });
                expectAll("partialDeepStrictEqual", true, [[array(1), array(1)], [array(1), []]]);
                expectAll("partialDeepStrictEqual", false, [[[], array(1)], [array(2), array(1)]]);
            }
            // Typed arrays compare their other properties too.
            const bytes = (items, extra) => Object.assign(new Uint8Array(items), extra);
            expectAll("partialDeepStrictEqual", true, [
                [bytes([1], { extra: 1 }), bytes([1], { extra: 1 })],
                [bytes([1], { extra: 1 }), bytes([1])],
                [bytes([1, 2, 3], { extra: 1, other: 2 }), bytes([1, 3], { extra: 1 })],
            ]);
            expectAll("partialDeepStrictEqual", false, [
                [bytes([1]), bytes([1], { extra: 1 })],
                [bytes([1], { extra: 2 }), bytes([1], { extra: 1 })],
                [bytes([1, 2, 3]), bytes([1, 3], { extra: 1 })],
                [bytes([1, 2, 3], { extra: 2 }), bytes([1, 3], { extra: 1 })],
                [bytes([1]), bytes([1], { "01": 1 })],
            ]);
            const cycle = { n: 1 }, expectedCycle = {};
            cycle.self = cycle;
            expectedCycle.self = expectedCycle;
            expectAll("partialDeepStrictEqual", true, [[cycle, expectedCycle]]);

            const nan = [[NaN, NaN], [[NaN], [NaN]], [{ a: NaN }, { a: NaN }], [new Map([[1, NaN]]), new Map([[1, NaN]])]];
            expectAll("deepEqual", true, nan);
            expectAll("notDeepEqual", false, nan);
            expectAll("equal", true, [[NaN, NaN]]);
            expectAll("notEqual", false, [[NaN, NaN]]);
            expectAll("deepEqual", false, [[NaN, 0], [NaN, "NaN"]]);
            expectAll("deepStrictEqual", true, [[new Float64Array([NaN]), new Float64Array([NaN])]]);
            expectAll("deepStrictEqual", false, [[new Float32Array([0]), new Float32Array([-0])]]);
            expectAll("deepEqual", true, [[new Float32Array([0]), new Float32Array([-0])]]);
            "#,
            "assert_partial_and_nan.mjs",
        )
        .unwrap();
}
