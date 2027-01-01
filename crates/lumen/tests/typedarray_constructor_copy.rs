use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn typedarray_constructor_copies_internal_elements() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        let result = engine.eval(r#"
            function assert(v) { if (!v) throw new Error('typedarray constructor'); }
            function throws(f) {
                let caught=false;
                try { f(); } catch(e) { caught=e instanceof TypeError; }
                assert(caught);
            }
            const source=new Uint8Array([1,2,3,255]);
            Object.defineProperty(source, Symbol.iterator, {get(){throw new Error('iterator read');}});
            Object.defineProperty(source, 'length', {get(){throw new Error('length read');}});
            const copy=new Uint8Array(source);
            assert(copy.join()==='1,2,3,255' && copy.buffer!==source.buffer);
            copy[0]=99; assert(source[0]===1);
            class Bytes extends Uint8Array {}
            const child=new Bytes(source);
            assert(child instanceof Bytes && child.join()==='1,2,3,255');
            const bits=new Uint32Array([0x7fc12345,0xffc54321]);
            const floats=new Float32Array(bits.buffer);
            const cloned=new Float32Array(floats);
            const result=new Uint32Array(cloned.buffer);
            assert(result[0]===bits[0] && result[1]===bits[1]);
            assert(new Uint16Array(new Float64Array([1.9,65537,-1])).join()==='1,1,65535');
            assert(new BigUint64Array(new BigInt64Array([-1n,2n]))[0]===18446744073709551615n);
            throws(()=>new Uint8Array(new BigInt64Array(0)));
            throws(()=>new BigInt64Array(new Uint8Array(0)));
            const shared=new Uint8Array(new SharedArrayBuffer(3)); shared.set([7,8,9]);
            const sharedCopy=new Uint8Array(shared);
            assert(sharedCopy.join()==='7,8,9' && sharedCopy.buffer instanceof ArrayBuffer);
            const rab=new ArrayBuffer(8,{maxByteLength:16});
            const tracking=new Uint8Array(rab); tracking.set([3,4]); rab.resize(12);
            assert(new Uint8Array(tracking).length===12);
            assert(new Uint8Array(tracking)[0]===3);
            const fixed=new Uint8Array(rab,4,8); rab.resize(4);
            throws(()=>new Uint8Array(fixed));
            const detached=new Uint8Array(new ArrayBuffer(2)); detached.buffer.transfer();
            throws(()=>new Uint8Array(detached));
            const iterable={*[Symbol.iterator](){yield 7;yield 9;}};
            assert(new Uint8Array(iterable).join()==='7,9');
            'passed'
        "#, false).unwrap();
        match result {
            Completion::Value(v) => assert_eq!(v, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn fixed_buffer_publication_keeps_brand_aliases_and_transfer() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        let result = engine
            .eval(
                r#"
            function assert(b){if(!b)throw Error("buffer")}
            class Words extends Uint16Array {}
            const a=new Words(5);
            a[2]=79; Object.preventExtensions(a);
            const b=a.subarray(2);
            const saved=b.buffer;
            assert(a.buffer===saved && saved instanceof ArrayBuffer);
            assert(saved.byteLength===10 && saved.maxByteLength===10 && !saved.resizable);
            assert(a.buffer!==new Words(5).buffer && b[0]===79);
            b[0]=81; assert(a[2]===81);
            const c=saved.transfer();
            assert(b.length===0 && a.length===0 && a.buffer===saved && saved.detached);
            assert(new Uint16Array(c)[2]===81);
            const empty=new Uint8Array(0);
            assert(empty.buffer.byteLength===0 && empty.buffer===empty.buffer);
            const r=new ArrayBuffer(4,{maxByteLength:12});
            const tracking=new Uint8Array(r);
            assert(!Reflect.preventExtensions(tracking) && tracking.buffer===r);
            r.resize(9); assert(tracking.length===9);
            "ok"
        "#,
                false,
            )
            .unwrap();
        match result {
            Completion::Value(v) => assert_eq!(v, "ok", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn array_input_observes_iterator_lookup_and_collects_before_conversion() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        let result = engine
            .eval(
                r#"
            function check(ok, what) { if (!ok) throw Error(what); }
            const numbers = Array.from({length: 320}, (_, i) => 2 * i - 1);
            const copy = new Uint8Array(numbers);
            numbers[0] = 42;
            check(copy.length === 320 && copy[0] === 255 && copy[319] === 125, "numeric copy");

            let gets = 0;
            const a = [{valueOf(){ a[1] = 99; return 7; }}, 2];
            Object.defineProperty(a, Symbol.iterator, {get(){
                gets++;
                a[1] = 3;
                return Array.prototype.values;
            }});
            check(new Uint8Array(a).join() === "7,3" && gets === 1 && a[1] === 99, "snapshot");

            const sparse = [1,,3];
            const proto = Object.create(Array.prototype);
            Object.defineProperty(proto, "1", {get(){sparse.push(4); return 2;}});
            Object.setPrototypeOf(sparse, proto);
            check(new Uint8Array(sparse).join() === "1,2,3,4", "inherited getter");
            const custom = [5,6];
            custom[Symbol.iterator] = function*(){yield 8;};
            check(new Uint8Array(custom).join() === "8", "iterator override");

            const iterProto = Object.getPrototypeOf([].values());
            const original = iterProto.next;
            let lookups = 0;
            Object.defineProperty(iterProto, "next", {configurable:true, get(){
                lookups++;
                return function(){return {done:true}};
            }});
            check(new Uint8Array([1,2]).length === 0 && lookups === 1, "next getter");
            Object.defineProperty(iterProto, "next", {value:original, writable:true});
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

#[test]
fn large_dense_number_array_to_typed_array() {
    let mut engine = Engine::new();
    let result = engine
        .eval(
            r#"
        const vertices = [];
        for (let i = 0; i < 300000; ++i) vertices.push(-0, 0.5, i, 1);
        const data = new Float32Array(vertices);
        vertices[1] = 42;
        [data.length, data.byteLength, Object.is(data[0], -0), data[1],
         data[1199998], data[1199999]].join()
    "#,
            false,
        )
        .unwrap();
    match result {
        Completion::Value(v) => assert_eq!(v, "1200000,4800000,true,0.5,299999,1"),
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}
