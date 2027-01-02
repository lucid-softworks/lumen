use lumen_runtime::Runtime;

// The same script passes in Node.js 26.15.1.
#[test]
fn assert_partial_and_nan() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert";
            import { isDeepStrictEqual } from "node:util";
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
            // Holes in the expected array take a position, but not a given one.
            expectAll("partialDeepStrictEqual", true, [
                [[1, 2, 3], [2, , ]],
                [[1, 2], [, 1]],
                [[1, 2], [, 2]],
                [[, 1], [1, , ]],
                [[, 1, 2], [1, 2]],
                [[1, , 2], [1, 2]],
                [[1, , { a: 1, b: 2 }], [, { a: 1 }]],
                [[1, , ], [, , ]],
            ]);
            expectAll("partialDeepStrictEqual", false, [
                [[1, 2], [2, , ]],
                [[1, 2, 3], [3, , ]],
                [[1, , ], [1, 2]],
                [[, , 1], [1, 1]],
                [[, 1, 2], [2, 1]],
                [[1, 2], [, 3]],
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
            // Regular expressions compare source, flags and lastIndex, then their other properties.
            const regexp = (source, flags, extra) => Object.assign(new RegExp(source, flags), extra);
            const buffer = (items) => new Uint8Array(items).buffer;
            expectAll("partialDeepStrictEqual", true, [
                [regexp("a", "", { extra: 1 }), /a/],
                [regexp("a", "", { meta: { x: 1, y: 2 } }), regexp("a", "", { meta: { x: 1 } })],
                [regexp("a", "g", { lastIndex: 1 }), regexp("a", "g", { lastIndex: 1 })],
                [buffer([1, 2, 3]), buffer([1, 3])],
                [new DataView(buffer([1, 2])), new DataView(buffer([2]))],
                [new AggregateError([1, 2]), new AggregateError([2])],
            ]);
            expectAll("partialDeepStrictEqual", false, [
                [/a/g, /a/],
                [regexp("a", "g", { lastIndex: 1 }), /a/g],
                [regexp("a", "", { meta: { x: 2 } }), regexp("a", "", { meta: { x: 1 } })],
                [/a/, regexp("a", "", { extra: 1 })],
                [buffer([1]), buffer([2])],
                [new DataView(buffer([1])), new DataView(buffer([2]))],
                [new AggregateError([1]), new AggregateError([2])],
                [Object(1), {}],
                [Promise.resolve(1), Promise.resolve(1)],
                [Promise.resolve(1), {}],
                // Only own enumerable properties count.
                [Object.create({ a: 1 }), { a: 1 }],
                [Object.defineProperty({}, "a", { value: 1 }), { a: 1 }],
            ]);
            const cycle = { n: 1 }, expectedCycle = {};
            cycle.self = cycle;
            expectedCycle.self = expectedCycle;
            expectAll("partialDeepStrictEqual", true, [[cycle, expectedCycle]]);
            // Cycles of sets match only when they have the same length.
            const ring = (length) => {
                const sets = Array.from({ length }, () => new Set());
                sets.forEach((set, i) => set.add(sets[(i + 1) % length]));
                return sets[0];
            };
            expectAll("partialDeepStrictEqual", true, [[ring(1), ring(1)], [ring(2), ring(2)]]);
            expectAll("partialDeepStrictEqual", false, [[ring(2), ring(1)], [ring(1), ring(2)], [ring(3), ring(2)]]);

            // The type must match on both sides.
            const typed = [new Uint8Array([1]), new Int8Array([1]), buffer([1]), Object(1), new Date(0)];
            for (const value of typed) {
                expectAll("partialDeepStrictEqual", false, [[value, {}], [{}, value]]);
            }
            expectAll("partialDeepStrictEqual", false, [
                [new Uint8Array([1]), { 0: 1 }],
                [new Uint8Array([1]), [1]],
                [new Uint8Array([1]), new Int8Array([1])],
                [new Uint8Array([1]), buffer([1])],
            ]);

            // A changed prototype must not hide the value of an object, or fake its type.
            const bare = (value) => Object.setPrototypeOf(value, null);
            const sameDates = [[bare(new Date(0)), new Date(0)], [new Date(0), bare(new Date(0))], [bare(new Date(0)), bare(new Date(0))]];
            const otherDates = [[bare(new Date(1)), new Date(0)], [new Date(1), bare(new Date(0))], [bare(new Date(1)), bare(new Date(0))]];
            for (const method of ["partialDeepStrictEqual", "deepEqual"]) {
                expectAll(method, true, [...sameDates, [Object.create(Date.prototype), {}], [Object.create(RegExp.prototype), {}]]);
                expectAll(method, false, [...otherDates, [Object.create(Date.prototype), new Date(0)], [/a/, Object.create(RegExp.prototype)]]);
            }
            expectAll("deepStrictEqual", true, sameDates.slice(2));
            expectAll("deepStrictEqual", false, otherDates);
            expectAll("partialDeepStrictEqual", true, [
                [new Error("a"), bare(new Error("a"))],
                [Object.create(Map.prototype), Object.create(Map.prototype)],
                [Object.create(Error.prototype), {}],
            ]);
            expectAll("partialDeepStrictEqual", false, [
                [bare(new Error("a")), bare(new Error("b"))],
                [bare(Object(1)), bare(Object(2))],
                [bare(new Uint8Array([1])), bare(new Uint8Array([2]))],
                [Object.create(Map.prototype), new Map()],
                [Object.create(Set.prototype), new Set()],
            ]);

            const nan = [[NaN, NaN], [[NaN], [NaN]], [{ a: NaN }, { a: NaN }], [new Map([[1, NaN]]), new Map([[1, NaN]])]];
            expectAll("deepEqual", true, nan);
            expectAll("notDeepEqual", false, nan);
            expectAll("equal", true, [[NaN, NaN]]);
            expectAll("notEqual", false, [[NaN, NaN]]);
            expectAll("deepEqual", false, [[NaN, 0], [NaN, "NaN"]]);
            expectAll("deepStrictEqual", true, [[new Float64Array([NaN]), new Float64Array([NaN])]]);
            expectAll("deepStrictEqual", false, [[new Float32Array([0]), new Float32Array([-0])]]);
            expectAll("deepEqual", true, [[new Float32Array([0]), new Float32Array([-0])]]);

            // Typed arrays of different types are never equal, even with the same items.
            expectAll("deepEqual", false, [
                [new Float64Array([1]), new Uint8Array([1])],
                [new Float32Array(), new Float64Array()],
            ]);
            expectAll("deepEqual", true, [[Buffer.from([1]), new Uint8Array([1])]]);

            // Strict comparisons of typed arrays tell apart NaN values with different bits.
            const fromBits = (Floats, Bits, one, nan) => {
                // `skip` items before the view and one after it, which the comparison must ignore.
                const view = (skip, ...items) => {
                    const all = new Bits(skip + items.length + 1).fill(one);
                    all.set(items, skip);
                    return new Floats(all.buffer, skip * Bits.BYTES_PER_ELEMENT, items.length);
                };
                const next = typeof nan === "bigint" ? nan + 1n : nan + 1;
                const same = [[view(0, nan), view(0, nan)], [view(0, next), view(2, next)]];
                const different = [[view(0, nan), view(0, next)], [view(1, nan), view(0, next)]];
                const nested = different.map(([a, b]) => [{ a }, { a: b }]);
                const longer = [[view(0, one, next), view(0, next)]];
                for (const method of ["deepStrictEqual", "partialDeepStrictEqual"]) {
                    expectAll(method, true, same);
                    expectAll(method, false, [...different, ...nested, [view(0, one, nan), view(0, next)]]);
                }
                expectAll("deepStrictEqual", false, longer);
                expectAll("partialDeepStrictEqual", true, longer);
                expectAll("notDeepStrictEqual", true, different);
                for (const [pairs, expected] of [[same, true], [different, false]]) {
                    for (const [a, b] of pairs) assert.equal(isDeepStrictEqual(a, b), expected);
                }
            };
            fromBits(Float64Array, BigUint64Array, 0x3ff0000000000000n, 0x7ff8000000000000n);
            fromBits(Float32Array, Uint32Array, 0x3f800000, 0x7fc00000);
            fromBits(Float16Array, Uint16Array, 0x3c00, 0x7e00);
            expectAll("partialDeepStrictEqual", false, [[new Float64Array([1, 0]), new Float64Array([-0])]]);
            "#,
            "assert_partial_and_nan.mjs",
        )
        .unwrap();
}
