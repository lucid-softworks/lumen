use lumen_runtime::Runtime;

#[test]
fn assert_matches_collection_objects_once_in_any_order() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert";
            const key = () => ({ x: 1 });
            const other = () => ({ x: 2 });
            assert.deepStrictEqual(new Set([key()]), new Set([key()]));
            assert.deepStrictEqual(new Map([[key(), 1]]), new Map([[key(), 1]]));
            assert.deepStrictEqual(new Set([key(), other()]), new Set([other(), key()]));
            assert.notDeepStrictEqual(new Set([key(), key()]), new Set([key(), other()]));
            const shared = key();
            assert.deepStrictEqual(
                new Map([[shared, 1], [key(), 2]]),
                new Map([[shared, 2], [key(), 1]])
            );
            assert.notDeepStrictEqual(
                new Map([[key(), 1], [key(), 1]]),
                new Map([[key(), 1], [key(), 2]])
            );
            assert.notDeepStrictEqual(new Set([1]), new Set(["1"]));
            assert.deepStrictEqual(new Map([[NaN, key()]]), new Map([[NaN, key()]]));
            const tag = Symbol("tag");
            assert.notDeepStrictEqual(new Set([{ [tag]: 1 }]), new Set([{ [tag]: 2 }]));
            assert.notDeepStrictEqual(new Map([[{ [tag]: 1 }, 0]]), new Map([[{}, 0]]));
            const hidden = Object.defineProperty(key(), tag, { value: 1 });
            assert.deepStrictEqual(new Set([hidden]), new Set([key()]));
            assert.notDeepStrictEqual(new Set([new Number(1)]), new Set([new Number(2)]));
            assert.notDeepStrictEqual(new Set([new ArrayBuffer(1)]), new Set([new ArrayBuffer(2)]));
            const a = new Set(), b = new Set();
            a.add({ parent: a });
            b.add({ parent: b });
            assert.deepStrictEqual(a, b);
            "#,
            "assert_collections.mjs",
        )
        .unwrap();
}
