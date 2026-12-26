use lumen_runtime::Runtime;

/// Wrapper objects and named array properties survive `structuredClone`, a `MessageChannel` and the
/// worker wire format (HTML StructuredSerializeInternal).
#[test]
fn structured_clone_wrappers_and_array_properties() {
    Runtime::new().eval_module(r#"
        const check = (ok, what) => { if (!ok) throw Error(what); };
        const viaPort = (value) => new Promise((resolve) => {
            const { port1, port2 } = new MessageChannel();
            port1.postMessage(value);
            port2.onmessage = (e) => { port1.close(); resolve(e.data); };
        });
        const viaWire = (value) => __deserializeClone(__serializeForClone(value));
        for (const copy of [structuredClone, viaPort, viaWire]) {
            const is = (ok, what) => check(ok, `${copy.name}: ${what}`);

            for (const value of [false, true, -0, NaN, 5, 3n, "", "ab"]) {
                const boxed = Object(value);
                boxed.extra = 1;
                const c = await copy({ a: boxed, b: boxed });
                is(typeof c.a === "object" && c.a !== boxed, `boxed ${typeof value}`);
                is(Object.getPrototypeOf(c.a) === Object.getPrototypeOf(boxed), "wrapper prototype");
                is(Object.is(c.a.valueOf(), value), `boxed value ${String(value)}`);
                is(c.a === c.b, "shared wrapper");
                is(!("extra" in c.a), "wrappers carry no properties");
            }
            class Tagged extends Number { get [Symbol.toStringTag]() { return "Tagged"; } }
            is((await copy(new Tagged(7))).valueOf() === 7, "tagged subclass");
            const fake = await copy({ [Symbol.toStringTag]: "Number", x: 1 });
            is(fake.x === 1 && !(fake instanceof Number), "a tag is not a wrapper");
            try { await copy([Object(Symbol("s"))]); throw Error("accepted a Symbol wrapper"); }
            catch (e) { is(e.name === "DataCloneError", e.message); }

            const list = [1, , 3, , ];
            list.tag = "x";
            list.self = list;
            Object.defineProperty(list, "hidden", { value: 1 });
            list[Symbol("s")] = 1;
            Object.defineProperty(list, "__proto__", { value: "own", enumerable: true });
            const c = await copy(list);
            is(Array.isArray(c) && c.length === 4, "length");
            is(Reflect.ownKeys(c).join() === "0,2,length,tag,self,__proto__", "keys " + Reflect.ownKeys(c).join());
            is(c.tag === "x" && c.self === c && Object.getPrototypeOf(c) === Array.prototype, "values");

            const log = [];
            const source = [0, 1, 2];
            Object.defineProperty(source, "0", { enumerable: true, get() { log.push("0"); delete source[2]; return "a"; } });
            Object.defineProperty(source, "z", { enumerable: true, get() { log.push("z"); return "b"; } });
            const g = await copy(source);
            is(log.join() === "0,z" && g[0] === "a" && g.z === "b", "getters run once, in order");
            is(g.length === 3 && !(2 in g), "a removed element stays a hole");
            const dense = [0, 1, undefined];
            Object.setPrototypeOf(dense, { get 1() { throw Error("read inherited index"); } });
            Object.defineProperty(dense, "0", { enumerable: true, get() { delete dense[1]; return "a"; } });
            const d = await copy(dense);
            is(d.length === 3 && d[0] === "a" && !Object.hasOwn(d, 1), "deleted index stays a hole");
            is(Object.hasOwn(d, 2) && d[2] === undefined, "own undefined is preserved");
        }
    "#, "structured_clone_wrappers_arrays.mjs").unwrap();
}
