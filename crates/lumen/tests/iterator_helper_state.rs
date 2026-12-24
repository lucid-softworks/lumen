use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn iterator_helpers_hide_their_state() {
    let source = r#"
        function same(actual, expected) {
            if (!Object.is(actual, expected)) throw new Error(`got ${String(actual)}, expected ${String(expected)}`);
        }
        const list = () => [1, 2, 3].values();
        const plain = { next: () => ({ value: 1, done: false }) };
        const makers = {
            map: () => list().map(x => x * 2),
            filter: () => list().filter(x => x > 1),
            take: () => list().take(2),
            drop: () => list().drop(1),
            flatMap: () => list().flatMap(x => [x, x]),
            chunks: () => list().chunks(2),
            windows: () => list().windows(2),
            concat: () => Iterator.concat([1], [2]),
            zip: () => Iterator.zip([[1, 2], [3, 4]]),
            zipKeyed: () => Iterator.zipKeyed({ a: [1, 2], b: [3, 4] }),
            from: () => Iterator.from(plain).take(3),
        };
        const drain = it => JSON.stringify([...it]);
        const slots = ['kind', 'done', 'running', 'gstarted', 'src', 'next', 'fn', 'count', 'n', 'started'];

        for (const [name, make] of Object.entries(makers)) {
            const it = make();
            same(name + Reflect.ownKeys(it).length, name + 0);
            same(Object.getOwnPropertySymbols(it).length, 0);
            same(Object.keys(Object.getOwnPropertyDescriptors(it)).length, 0);

            // A proxy sees no slots either, and its traps may omit them.
            same(Reflect.ownKeys(new Proxy(make(), {})).length, 0);
            same(Reflect.ownKeys(new Proxy(make(), { ownKeys: () => [] })).length, 0);
            same(Reflect.ownKeys(new Proxy(Object.freeze(make()), { ownKeys: () => [] })).length, 0);

            // Properties with the old slot names are ordinary properties.
            const expected = drain(make());
            for (const slot of slots) {
                it['__ih_' + slot] = true;
                it['__zip_' + slot] = true;
            }
            it.__zip_finished = it.__cc_idx = 9;
            same(name + drain(it), name + expected);
            same(it.__ih_done, true);

            // They do not leak in from the prototype either.
            Iterator.prototype.__ih_done = Iterator.prototype.__ih_running = true;
            Iterator.prototype.__zip_finished = Iterator.prototype.__zip_running = true;
            same(name + drain(make()), name + expected);
            for (const key of ['__ih_done', '__ih_running', '__zip_finished', '__zip_running']) delete Iterator.prototype[key];

            // No property key reaches the state, whatever it contains.
            const defined = make();
            for (const slot of ['ih_done', 'ih_kind', 'ih_next', 'ih_src', 'ih_count', 'ih_running', 'cc_idx',
                                'zip_finished', 'zip_iters', 'zip_running', 'wrap_iter', 'wrap_next']) {
                for (const key of [slot, '__' + slot, '#' + slot, '#' + String.fromCharCode(0) + slot]) {
                    Object.defineProperty(defined, key, { value: true });
                    same(defined[key], true);
                }
            }
            same(name + drain(defined), name + expected);

            // Freezing an iterator does not stop it.
            const frozen = Object.freeze(make());
            same(Object.isFrozen(frozen), true);
            same(name + drain(frozen), name + expected);
            same(Object.isFrozen(Object.preventExtensions(make())), true);
        }
        const wrapped = Iterator.from(plain);
        same(Reflect.ownKeys(wrapped).length, 0);
        for (const slot of ['wrap_iter', 'wrap_next']) {
            Object.defineProperty(wrapped, '#' + String.fromCharCode(0) + slot, { value: true });
        }
        same(wrapped.next().value, 1);

        // A long chain of helpers is released without recursion.
        let chain = list();
        for (let k = 0; k < 100000; k++) chain = chain.take(1);
        chain = null;

        // Every helper runs the shared prototype methods, which still reject other receivers.
        const proto = Object.getPrototypeOf(list().map(x => x));
        same(Object.getPrototypeOf(makers.zip()), proto);
        same(JSON.stringify(proto.next.call(makers.zip())), '{"value":[1,3],"done":false}');
        let closed = 0;
        const closing = () => ({ next: () => ({ value: 1, done: false }), return() { closed++; return {}; } });
        const zipped = Iterator.zip([closing(), closing()]);
        zipped.next();
        same(zipped.return().done, true);
        same(zipped.return().done, true);
        same(zipped.next().done, true);
        same(closed, 2);
        for (const method of ['next', 'return']) {
            for (const bad of [{}, { __ih_kind: 'map', __zip_iters: [] }, (function* () {})(), Object.create(makers.zip())]) {
                let error;
                try { proto[method].call(bad); } catch (e) { error = e; }
                same(error instanceof TypeError, true);
            }
        }
        'passed'
    "#;

    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        // Run cold on the interpreter first, then compiled from the first call.
        for threshold in [u32::MAX, 0] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            engine.set_tier_threshold(threshold);
            match engine.eval(source, false).unwrap() {
                Completion::Value(value) => assert_eq!(value, "passed", "{tier:?} {threshold}"),
                Completion::Throw { name, message } => {
                    panic!("{tier:?} {threshold}: {name}: {message}")
                }
            }
        }
    }
}
