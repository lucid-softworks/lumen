//! Growing a SharedArrayBuffer extends the memory its views read and write.

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn grown_shared_array_buffer_exposes_new_bytes() {
    let source = r#"
        function same(actual, expected, label) {
            if (!Object.is(actual, expected)) throw new Error(label + ': got ' + String(actual) + ', expected ' + String(expected));
        }

        // The reproduction from #993: a length-tracking view's iterator sees the grown byte.
        const b = new SharedArrayBuffer(2, { maxByteLength: 4 });
        const v = new Uint8Array(b);
        const it = v.values();
        it.next();
        it.next();
        b.grow(3);
        v[2] = 9;
        same(it.next().value, 9, 'values after grow');
        same(it.next().done, true, 'values done');

        const limited = new SharedArrayBuffer(2, { maxByteLength: 4 });
        Object.defineProperty(limited, "maxByteLength", { value: 8 });
        let error;
        try { limited.grow(6); } catch (e) { error = e.name; }
        same(error, "RangeError", "shadowed maximum");
        same(limited.byteLength, 2, "failed grow preserves length");
        const locked = new SharedArrayBuffer(2);
        Object.defineProperty(locked, "growable", { value: true });
        Object.defineProperty(locked, "maxByteLength", { value: 8 });
        try { locked.grow(6); } catch (e) { error = e.name; }
        same(error, "TypeError", "shadowed growable");
        same(locked.byteLength, 2, "fixed length unchanged");

        // Indexed reads and writes reach the grown bytes.
        const s = new SharedArrayBuffer(4, { maxByteLength: 16 });
        const u8 = new Uint8Array(s);
        const i32 = new Int32Array(s);
        const fixed = new Uint8Array(s, 0, 4);
        u8[3] = 3;
        s.grow(12);
        same(s.byteLength, 12, 'byteLength');
        same(u8.length, 12, 'tracking length');
        same(i32.length, 3, 'tracking Int32 length');
        same(fixed.length, 4, 'fixed length');
        same(u8[3], 3, 'old byte kept');
        same(u8[11], 0, 'new bytes are zero');
        u8[11] = 7;
        same(u8[11], 7, 'write to grown byte');
        i32[2] = -5;
        same(i32[2], -5, 'Int32 write to grown element');
        same(new Uint8Array(s)[11], 0xff, 'new view sees writes');
        same(Atomics.add(i32, 2, 6), -5, 'Atomics.add old value');
        same(Atomics.load(i32, 2), 1, 'Atomics.load');
        same(new DataView(s).getUint8(11), 0, 'DataView reads grown bytes');
        new DataView(s).setUint8(10, 4);
        same(u8[10], 4, 'DataView writes grown bytes');
        u8.fill(2, 4, 8);
        same(Array.from(u8.subarray(4, 8)).join(), '2,2,2,2', 'fill grown range');
        u8.set([8, 9], 6);
        same(u8.slice(6, 8).join(), '8,9', 'set and slice grown range');
        same(new Uint8Array(s.slice(10, 12)).join(), '4,0', 'SharedArrayBuffer slice');

        // Every iterator kind, and for-of, reads the grown elements.
        const g = new SharedArrayBuffer(1, { maxByteLength: 3 });
        const gv = new Uint8Array(g);
        const values = gv.values(), keys = gv.keys(), entries = gv.entries();
        values.next(); keys.next(); entries.next();
        g.grow(3);
        gv[1] = 4;
        gv[2] = 5;
        same(values.next().value, 4, 'values');
        same(keys.next().value, 1, 'keys');
        same(entries.next().value.join(), '1,4', 'entries');
        const seen = [];
        for (const x of gv) seen.push(x);
        same(seen.join(), '0,4,5', 'for-of');
        same([...new Uint8Array(g, 1)].join(), '4,5', 'tracking view with offset');
        function sum(a) { let t = 0; for (let i = 0; i < a.length; i++) t += a[i]; return t; }
        function fillFrom(a, x) { for (let i = 0; i < a.length; i++) a[i] = x + i; }
        g.grow(3);
        same(sum(gv), 9, 'loop reads grown elements');
        fillFrom(gv, 10);
        same(sum(gv), 33, 'loop writes grown elements');

        // A resizable ArrayBuffer behaves the same way.
        const r = new ArrayBuffer(2, { maxByteLength: 4 });
        const rv = new Uint8Array(r);
        const rit = rv.values();
        rit.next();
        rit.next();
        r.resize(3);
        rv[2] = 9;
        same(rit.next().value, 9, 'resizable values after resize');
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
