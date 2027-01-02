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
            assert.notDeepStrictEqual(new Set([new Error("a")]), new Set([new Error("b")]));
            const box = n => Object.defineProperty(Object(n), "valueOf", { value: () => 0 });
            assert.notDeepStrictEqual(new Map([[box(1), 0]]), new Map([[box(2), 0]]));
            assert.notDeepStrictEqual(new Set([new Number(1)]), new Set([new Number(2)]));
            assert.notDeepStrictEqual(new Set([new ArrayBuffer(1)]), new Set([new ArrayBuffer(2)]));
            const date = ms => Object.defineProperty(new Date(ms), "getTime", { value: () => 0 });
            assert.notDeepStrictEqual(new Set([date(1)]), new Set([date(2)]));
            const a = new Set(), b = new Set();
            a.add({ parent: a });
            b.add({ parent: b });
            assert.deepStrictEqual(a, b);
            const self = new Set(), first = new Set(), second = new Set();
            self.add(self);
            first.add(second);
            second.add(first);
            assert.notDeepStrictEqual(self, first);
            assert.notDeepStrictEqual(first, self);
            "#,
            "assert_collections.mjs",
        )
        .unwrap();
}

// The same script passes in Node.js 26.13.0.
#[test]
fn loose_deep_equal_coerces_primitive_members_and_keys() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert";
            const check = (equal, a, b) => {
                for (const [x, y] of [[a, b], [b, a], [[a], [b]]]) {
                    assert[equal ? "deepEqual" : "notDeepEqual"](x, y);
                    assert.notDeepStrictEqual(x, y);
                }
            };
            const set = (...items) => new Set(items);
            const map = (...entries) => new Map(entries);

            check(true, set(1), set("1"));
            check(true, set(0, 2n, null, "a"), set("a", undefined, 2, false));
            check(true, set({ x: 1 }, 1), set("1", { x: "1" }));
            // "1" is in both sets, so 1 has to match true.
            check(true, set(1, "1"), set("1", true));
            // Searching in another order would leave "01" without a match.
            check(true, set(0, 1n, "01"), set(1, "1", "0"));
            check(false, set(1), set("a"));
            check(false, set(0), set(null));
            check(false, set(1), set([1]));
            // Each member matches only once.
            check(false, set(1, true), set("1", "2"));

            check(true, map([1, 1]), map(["1", 1]));
            check(true, map([null, { x: 1 }], [2, 0]), map(["2", false], [undefined, { x: "1" }]));
            check(false, map([1, 1]), map(["1", 2]));
            check(false, map([1, 1]), map([[1], 1]));
            check(false, map([1, "1"]), map(["1", ["1"]]));
            // The values decide which of the two keys matches.
            check(true, map([1, "a"], ["1", "b"]), map([1, "b"], ["1", "a"]));
            check(false, map([1, "a"], ["1", "b"]), map([1, "b"], ["1", "b"]));
            check(false, map([null, 1], [undefined, 2]), map([null, 2], [undefined, 1]));
            check(false, set(1), map([1, 1]));
            check(false, map([1, {}]), map(["1", set()]));
            "#,
            "assert_loose_collections.mjs",
        )
        .unwrap();
}

// Matches Node.js v26.13.1 compareSmallSets behavior for Sets with < 3 entries (#1750).
#[test]
fn loose_deep_equal_matches_node_small_set_comparison() {
    use lumen_host::Tier;

    let source = r#"
        import assert from "node:assert";

        const check = (equal, a, b, label) => {
            try {
                assert.deepEqual(a, b);
                if (!equal) throw Error(`${label}: expected ERR_ASSERTION, passed`);
            } catch (err) {
                if (equal || err?.code !== "ERR_ASSERTION") {
                    throw Error(`${label}: unexpected ${err?.code ?? err}`);
                }
            }
        };

        const target = new Set([1, true]);
        check(true, new Set(["1", 1]), target, '["1", 1] vs [1, true]');
        check(false, new Set([1, "1"]), target, '[1, "1"] vs [1, true]');
        check(true, new Set([1, null]), target, '[1, null] vs [1, true]');
        check(true, new Set([null, 1]), target, '[null, 1] vs [1, true]');

        // Swapped argument order (matches Node.js v26.13.1 compareSmallSets exactly).
        check(true, target, new Set(["1", 1]), '[1, true] vs ["1", 1]');
        check(false, target, new Set([1, "1"]), '[1, true] vs [1, "1"]');
        check(false, target, new Set([1, null]), '[1, true] vs [1, null]');
        check(false, target, new Set([null, 1]), '[1, true] vs [null, 1]');

        // Three-item Sets stay on the general path.
        check(true, new Set([1, "1", 5]), new Set([1, true, 5]), '3-item [1, "1", 5]');
        check(false, new Set([1, null, 5]), new Set([1, true, 5]), '3-item [1, null, 5]');

        // One-item loose and strict Set cases.
        check(true, new Set([1]), new Set(["1"]), '1-item 1 vs "1"');
        check(true, new Set([null]), new Set([undefined]), '1-item null vs undefined');
        check(false, new Set([Symbol()]), new Set([Symbol()]), '1-item distinct symbols');
        check(false, new Set(["abc"]), new Set([0]), '1-item non-numeric string vs 0');
        check(true, new Set([NaN]), new Set([NaN]), '1-item NaN');
        check(false, new Set([NaN]), new Set(["NaN"]), '1-item NaN vs "NaN"');

        // Two-item strict object Sets.
        assert.deepStrictEqual(new Set([{ a: 1 }, { b: 2 }]), new Set([{ b: 2 }, { a: 1 }]));
        assert.notDeepStrictEqual(new Set([{ a: 1 }, { b: 2 }]), new Set([{ a: 1 }, { b: 3 }]));
        "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        Runtime::with_tier(Some(tier))
            .eval_module(source, "assert_small_sets.mjs")
            .unwrap();
    }
}
