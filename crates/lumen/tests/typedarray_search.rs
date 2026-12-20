use lumen::{bytecode::Tier, Completion, Engine};

fn check(source: &str) {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        let script = format!(
            "function eq(a,b) {{ if (a !== b) throw Error(a + ' !== ' + b); }}\n{source}\n'passed'"
        );
        match engine.eval(&script, false).unwrap() {
            Completion::Value(v) => assert_eq!(v, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn search_respects_view_bounds_and_exact_element_values() {
    check(
        r#"
        for (const C of [Uint8Array, Uint8ClampedArray, Int8Array, Uint16Array]) {
            const a = new C([99, 0, 10, 1, 10, 99]).subarray(1, 5);
            eq(a.indexOf(99), -1);
            eq(a.lastIndexOf(99), -1);
            eq(a.includes(99), false);
            eq(a.indexOf(-0), 0);
            eq(a.indexOf(10, 2.9), 3);
            eq(a.indexOf(10, -3.9), 1);
            eq(a.indexOf(10, Infinity), -1);
            eq(a.indexOf(10, -Infinity), 1);
            eq(a.lastIndexOf(10), 3);
            eq(a.lastIndexOf(10, undefined), -1);
            eq(a.lastIndexOf(10, NaN), -1);
            eq(a.lastIndexOf(10, Infinity), 3);
            eq(a.lastIndexOf(10, -2.9), 1);
            eq(a.lastIndexOf(0, -4), 0);
            eq(a.lastIndexOf(0, -5), -1);
            eq(a.lastIndexOf(0, -Infinity), -1);
            eq(a.includes(10, -1), true);
            for (const x of [NaN, Infinity, -1, 10.1, 266, '10', true, 10n,
                             { valueOf() { throw Error('coerced needle'); } }]) {
                eq(a.indexOf(x), -1);
                eq(a.lastIndexOf(x), -1);
                eq(a.includes(x), false);
            }
        }
        const u = new Uint8ClampedArray([255, 0]);
        eq(u.indexOf(256), -1);
        eq(u.lastIndexOf(-1), -1);
        eq(u.includes(255), true);
        const signed = new Int8Array([-128, -1, 127]);
        eq(signed.indexOf(-128), 0);
        eq(signed.lastIndexOf(-1), 1);
        eq(signed.includes(255), false);
        const f = new Float64Array([NaN, -0]);
        eq(f.includes(NaN), true);
        eq(f.indexOf(NaN), -1);
        eq(f.lastIndexOf(0), 1);
        const big = new BigInt64Array([2n, 2n]);
        eq(big.lastIndexOf(2n), 1);
        eq(big.indexOf(2), -1);
        const shared = new Uint8Array(new SharedArrayBuffer(3));
        shared[1] = 10;
        eq(shared.indexOf(10), 1);
        eq(shared.lastIndexOf(10), 1);
        eq(shared.includes(10), true);
    "#,
    );
}

#[test]
fn search_revalidates_after_from_index_coercion() {
    check(
        r#"
        for (const method of ['indexOf', 'lastIndexOf', 'includes']) {
            const miss = method === 'includes' ? false : -1;
            const fail = { valueOf() { throw 42; } };
            eq(new Uint8Array(0)[method](1, fail), miss);
            let thrown;
            try { new Uint8Array(1)[method]('1', fail); } catch (e) { thrown = e; }
            eq(thrown, 42);
            const a = new Uint8Array([1, 2]);
            eq(a[method](undefined, {valueOf() { a.buffer.transfer(); return 0; }}),
               method === 'includes' ? true : -1);
            try { a[method](1, fail); } catch (e) { thrown = e; }
            eq(thrown instanceof TypeError, true);
            const b = new ArrayBuffer(5, {maxByteLength: 8});
            const fixed = new Uint8Array(b, 1, 4);
            fixed[0] = 7;
            eq(fixed[method](7, {valueOf() { b.resize(3); return 0; }}), miss);
            const tracking = new Uint8Array(b, 1);
            eq(tracking[method](8, {valueOf() {
                b.resize(8); tracking[2] = 8; return method === 'lastIndexOf' ? 7 : 0;
            }}), miss);
        }
        const b = new ArrayBuffer(5, {maxByteLength: 8});
        const a = new Uint8Array(b, 1);
        a.set([1, 2, 3, 4]);
        eq(a.indexOf(2, {valueOf() { b.resize(3); return -2; }}), -1);
        eq(a.lastIndexOf(1, {valueOf() { b.resize(2); return -1; }}), 0);
        eq(a.includes(undefined, {valueOf() { b.resize(1); return 1; }}), false);
    "#,
    );
}

#[test]
fn byte_search_handles_block_boundaries_and_unaligned_starts() {
    check(
        r#"
        const storage = new Uint8Array(104);
        storage[0] = storage[103] = 10;
        const view = storage.subarray(1, 103);
        for (const start of [0, 1, 5]) {
            for (const offset of [0, 15, 16, 31, 32, 33, 63, 64, 95, 96]) {
                const index = start + offset;
                view[index] = 10;
                eq(view.indexOf(10, start), index);
                eq(view.includes(10, start), true);
                eq(view.indexOf(10, index + 1), -1);
                view[index] = 0;
            }
        }
        view[32] = view[33] = view[64] = 10;
        eq(view.indexOf(10), 32);
        eq(view.indexOf(10, 33), 33);
        eq(view.indexOf(10, 34), 64);
    "#,
    );
}
