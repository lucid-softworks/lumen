use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn direct_typed_array_copy_and_descriptors() {
    let source = r#"
        function assert(ok, label) { if (!ok) throw new Error(label); }
        function keys(value) { return Reflect.ownKeys(value).map(String).join(","); }

        const src = new Int16Array([-7, 18]);
        const sym = Symbol("tag");
        let gets = 0;
        src[sym] = "symbol";
        src["01"] = "string";
        Object.defineProperty(src, "hidden", {value: 42});
        Object.defineProperty(src, "name", {enumerable: true, get() { gets++; return "view"; }});
        const desc = Object.getOwnPropertyDescriptors(src);
        assert(gets === 0 && typeof desc.name.get === "function", "descriptor getter not invoked");
        assert(keys(desc) === "0,1,01,hidden,name,Symbol(tag)", "descriptor keys");
        assert(desc[0].value === -7 && desc[0].enumerable && desc[0].configurable &&
            desc[0].writable && !desc.hidden.enumerable && desc[sym].value === "symbol", "flags");

        const {0: head, [sym]: tag, ...tail} = src;
        assert(head === -7 && tag === "symbol" && keys(tail) === "1,01,name" && tail[1] === 18, "rest");
        for (const copy of [Object.assign({}, src), {...src}]) {
            assert(keys(copy) === "0,1,01,name,Symbol(tag)", "copy keys");
            assert(copy[0] === -7 && copy[1] === 18 && copy[sym] === "symbol" &&
                copy["01"] === "string" && copy.name === "view", "copy values");
        }
        assert(gets === 3, "one Get per copy");

        const buffer = new ArrayBuffer(3, {maxByteLength: 4});
        const view = new Uint8Array(buffer);
        view.set([7, 8, 9]);
        view.end = true;
        const target = {set 0(n) { assert(n === 7, "setter receives first value"); buffer.resize(1); view.added = true; }};
        Object.assign(target, view);
        assert(keys(target) === "0,end" && target.end, "assign skips invalidated indices and new expando");

        const fixed = new Uint8Array(buffer, 0, 1);
        fixed.extra = "kept";
        buffer.resize(0);
        assert(keys({...fixed}) === "extra" && keys(Object.getOwnPropertyDescriptors(fixed)) === "extra", "OOB");
        buffer.transfer();
        assert(keys(Object.assign({}, fixed)) === "extra" && keys({...fixed}) === "extra", "detached");

        const bytes = new Uint8Array([1, 2, 3, 4]);
        const offset = new Uint8Array(bytes.buffer, 1, 2);
        assert(JSON.stringify({...offset}) === '{"0":2,"1":3}', "spread respects byte offset and length");
        const bigint = new BigInt64Array([4n]);
        assert(Object.assign({}, bigint)[0] === 4n, "assign preserves BigInt elements");
        assert(({...bigint})[0] === 4n && Object.getOwnPropertyDescriptors(bigint)[0].value === 4n, "BigInt");
        const throwing = new Uint8Array([1]);
        Object.defineProperty(throwing, "fail", {enumerable: true, get() {throw 42;}});
        const partial = {};
        try { Object.assign(partial, throwing); throw 0; } catch (e) { assert(e === 42 && partial[0] === 1, "abrupt assign"); }
        try { ({...throwing}); throw 0; } catch (e) { assert(e === 42, "abrupt spread"); }
        const immutable = new Uint8Array(new ArrayBuffer(1).transferToImmutable());
        const frozenElement = Object.getOwnPropertyDescriptors(immutable)[0];
        assert(frozenElement.enumerable && !frozenElement.writable && !frozenElement.configurable, "immutable element");

        "passed";
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(v) => assert_eq!(v, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn copy_within_moves_overlapping_view_bytes() {
    let source = r#"
        const words = new Uint32Array([7, 0x7f800001, 2, 3, 4, 9]);
        const view = new Float32Array(words.buffer, 4, 4);
        if (view.copyWithin(1, 0, 3) !== view ||
            words.join() !== "7,2139095041,2139095041,2,3,9")
            throw new Error("right overlap or NaN bits");
        view.copyWithin(0, -2);
        if (words.join() !== "7,2,3,2,3,9") throw new Error("left overlap");
        const bytes = new Uint8Array(1024 * 1024);
        bytes[bytes.length - 2] = 41;
        bytes.copyWithin(1, 0);
        if (bytes[bytes.length - 1] !== 41) throw new Error("large copy");
        "passed";
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(v) => assert_eq!(v, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
