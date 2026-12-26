#[test]
fn clone_identity_and_v8_properties() {
    let source = r#"
        import v8 from "node:v8";
        const round = x => v8.deserialize(v8.serialize(x));
        for (const x of [5, false, "abc", 7n]) {
            const wrapper = Object(x);
            const [a,b] = round([wrapper, wrapper]);
            if (typeof a !== "object" || a !== b || a.valueOf() !== x) throw Error("wrapper " + x);
        }
        const arr = [1];
        arr.tag = "x";
        arr.self = arr;
        arr.length = 4;
        const copy = round(arr);
        if (copy.tag !== "x" || copy.self !== copy || copy.length !== 4 || 2 in copy)
            throw Error("array properties");
        const changing = [0, 1, undefined];
        Object.defineProperty(changing, 0, {
            get() { delete changing[1]; return 42; },
        });
        const [changed, tail] = round([changing, "tail"]);
        if (changed.length !== 3 || changed[0] !== 42 || Object.hasOwn(changed, 1) ||
            !Object.hasOwn(changed, 2) || changed[2] !== undefined || tail !== "tail")
            throw Error("deleted array key");
        for (const item of [new Proxy({}, {}), new WeakMap(), new WeakSet()]) {
            let name;
            try { structuredClone(item); } catch (e) { name = e.name; }
            if (name !== "DataCloneError") throw Error("expected DataCloneError");
        }
        const d = new Date(123), r = /test/gi;
        const error = new Error("example", {cause:{d,r}});
        error.cause.error = error;
        const [a,b,c,e,f] = structuredClone([d,d,r,r,error]);
        if (a === d || a !== b || +a !== 123 || c === r || c !== e || c.flags !== "gi")
            throw Error("identity");
        if (f.cause.d !== a || f.cause.r !== c || f.cause.error !== f ||
            Object.keys(f).includes("cause")) throw Error("cause");
    "#;
    lumen_runtime::Runtime::new()
        .eval_module(source, "clone.mjs")
        .unwrap();
}
