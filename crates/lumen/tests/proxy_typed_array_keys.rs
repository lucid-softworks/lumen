use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn proxy_without_own_keys_trap_lists_typed_array_indices() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        let result = engine
            .eval(
                r#"
            function assert(ok, what) { if (!ok) throw new Error(what); }
            const p = new Proxy(new Uint8Array(1), {});
            assert(JSON.stringify(Object.keys(p)) === '["0"]', "Object.keys");
            assert(JSON.stringify(Reflect.ownKeys(p)) === '["0"]', "Reflect.ownKeys");
            assert(JSON.stringify(Object.getOwnPropertyNames(p)) === '["0"]', "names");
            assert(JSON.stringify(Object.entries(p)) === '[["0",0]]', "entries");
            assert(JSON.stringify({ ...p }) === '{"0":0}', "spread");
            assert(
                JSON.stringify(Object.getOwnPropertyDescriptors(p)) ===
                    '{"0":{"value":0,"writable":true,"enumerable":true,"configurable":true}}',
                "descriptors"
            );
            let frozen = false;
            try { Object.freeze(p); } catch (e) { frozen = e instanceof TypeError; }
            assert(frozen, "freeze");

            const a = new Uint8Array([7, 8, 9]);
            a.extra = 1;
            const sym = Symbol("s");
            a[sym] = 2;
            const q = new Proxy(a, {});
            assert(JSON.stringify(Object.keys(q)) === '["0","1","2","extra"]', "expandos");
            const keys = Reflect.ownKeys(q);
            assert(
                keys.length === 5 &&
                    keys[0] === "0" && keys[1] === "1" && keys[2] === "2" &&
                    keys[3] === "extra" && keys[4] === sym,
                "own key order"
            );
            const copy = { ...q };
            assert(copy[0] === 7 && copy[2] === 9 && copy.extra === 1 && copy[sym] === 2, "copy");

            const b = new Uint8Array(1);
            b["01"] = 2;
            b["+1"] = 3;
            const rb = new Proxy(b, {});
            assert(
                JSON.stringify(Reflect.ownKeys(rb)) === '["0","01","+1"]',
                "non-canonical numeric keys stay ordinary expandos"
            );
            assert(
                JSON.stringify(Object.keys(rb)) === '["0","01","+1"]',
                "enumeration keeps non-canonical expandos"
            );
            const spreadB = { ...rb };
            assert(
                spreadB[0] === 0 && spreadB["01"] === 2 && spreadB["+1"] === 3,
                "spread retains non-canonical expandos"
            );

            const shadow = new Uint8Array(1);
            Object.defineProperty(shadow, "length", { value: 5, enumerable: true });
            const ps = new Proxy(shadow, {});
            assert(
                JSON.stringify(Reflect.ownKeys(ps)) === '["0","length"]',
                "own length property survives ownKeys with internal element count"
            );
            assert(
                JSON.stringify(Object.keys(ps)) === '["0","length"]',
                "own length property is enumerable"
            );
            const spreadShadow = { ...ps };
            assert(
                spreadShadow[0] === 0 && spreadShadow.length === 5,
                "spread retains shadowed length property"
            );

            let ownKeysCalls = 0;
            const trapped = new Proxy(new Uint8Array([5]), {
                ownKeys(target) {
                    ownKeysCalls++;
                    return Reflect.ownKeys(target);
                },
            });
            assert(Object.keys(trapped).join() === "0" && ownKeysCalls === 1, "ownKeys trap");
            "passed"
        "#,
                false,
            )
            .unwrap();
        match result {
            Completion::Value(v) => assert_eq!(v, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
