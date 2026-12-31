use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn proxy_own_keys_stops_at_the_first_invalid_entry() {
    let source = r#"
        function check(name, invalid, list) {
            let reads = [];
            const result = {
                get length() { reads.push('length'); return 3; },
                get 0() { reads.push('0'); return 'a'; },
                get 1() { reads.push('1'); return invalid; },
                get 2() { reads.push('2'); throw new Error('read past the invalid entry'); },
            };
            const proxy = new Proxy({}, { ownKeys() { return result; } });
            let caught;
            try { list(proxy); } catch (error) { caught = error; }
            if (!(caught instanceof TypeError)) throw new Error(`${name}: got ${String(caught)}`);
            if (reads.join() !== 'length,0,1') throw new Error(`${name}: read ${reads.join()}`);
        }
        for (const invalid of [1, undefined, null, true, 1n, {}, Object('b')]) {
            check('Reflect.ownKeys', invalid, Reflect.ownKeys);
            check('Object.keys', invalid, Object.keys);
            check('Object.values', invalid, Object.values);
            check('Object.getOwnPropertySymbols', invalid, Object.getOwnPropertySymbols);
            check('spread', invalid, proxy => ({ ...proxy }));
        }

        // Duplicates are only rejected once the whole list has been read.
        let reads = 0;
        const duplicates = new Proxy({}, {
            ownKeys() { return { length: 3, 0: 'a', 1: 'a', get 2() { reads++; return 'b'; } }; },
        });
        let caught;
        try { Reflect.ownKeys(duplicates); } catch (error) { caught = error; }
        if (!(caught instanceof TypeError) || reads !== 1) throw new Error(`duplicates: ${reads}`);

        // Strings and symbols are kept in order.
        const symbol = Symbol('s');
        const valid = new Proxy({}, { ownKeys() { return { length: 2, 0: symbol, 1: 'a' }; } });
        const keys = Reflect.ownKeys(valid);
        if (keys.length !== 2 || keys[0] !== symbol || keys[1] !== 'a') throw new Error('valid keys');
        'passed'
    "#;

    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(value) => assert_eq!(value, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
