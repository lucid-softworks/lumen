use lumen_runtime::Runtime;

#[test]
fn collections_and_getters_are_visited_depth_first() {
    Runtime::new().eval_module(r#"
        const log = [];
        const key = { get child() { log.push("key"); return { get x() {
            log.push("child");
            delete root.later;
            return key;
        }}; }};
        const value = { get x() { log.push("value"); return root; } };
        const map = new Map([[key, value]]);
        const set = new Set([map, key]);
        set.add(set);
        map.set(map, set);
        const root = {map, set, key, value, later: 1, get last() { log.push("last"); return 2; }};
        Object.setPrototypeOf(root, {get later() { throw Error("inherited read"); }});
        Object.defineProperty(root, "__proto__", {value: key, enumerable: true});
        const c = structuredClone(root);
        if (log.join() !== "key,child,value,last" || Object.hasOwn(c, "later")) throw Error(log);
        if (c.key.child.x !== c.key || c.map.get(c.key) !== c.value || c.value.x !== c ||
            c.map.get(c.map) !== c.set || !c.set.has(c.set) || !c.set.has(c.key) ||
            c.__proto__ !== c.key || Object.getPrototypeOf(c) !== Object.prototype) throw Error("identity");
        let chain = {};
        const first = chain;
        for (let i = 0; i < 5000; i++) chain = chain.next = {};
        chain.next = first;
        const copy = structuredClone(first);
        let node = copy;
        for (let i = 0; i <= 5000; i++) node = node.next;
        if (node !== copy || node === first) throw Error("deep cycle");
    "#, "clone_graph.mjs").unwrap();
}

#[test]
fn clone_uses_buffer_slots_and_preserves_view_aliases() {
    Runtime::new()
        .eval_module(
            r#"
        const b = new ArrayBuffer(24, {maxByteLength: 48});
        const bytes = new Uint8Array(b, 4);
        const view = new DataView(b, 3, 8);
        const words = new Uint16Array(b, 2, 5);
        bytes[0] = 77;
        for (const x of [bytes, words, view]) {
            for (const name of ["buffer", "byteOffset", "length", "constructor"]) {
                Object.defineProperty(x, name, {get() {throw Error(name);}});
            }
        }
        const c = structuredClone({bytes, view, words, b, again: bytes});
        if (c.bytes !== c.again || c.bytes.buffer !== c.b || c.words.buffer !== c.b ||
            c.view.buffer !== c.b || c.view.getUint8(1) !== 77 || c.words.byteOffset !== 2 ||
            c.words.length !== 5 || c.view.byteLength !== 8) throw Error("views");
        c.b.resize(32);
        c.bytes[0] = 1;
        if (c.bytes.length !== 28 || c.words.length !== 5 || bytes[0] !== 77) throw Error("resize");
        const shared = new SharedArrayBuffer(8);
        const s = structuredClone({shared, bytes: new Uint8Array(shared)});
        s.bytes[0] = 12;
        if (s.bytes.buffer !== s.shared || s.shared === shared ||
            new Uint8Array(shared)[0] !== 12) throw Error("shared");
        const transferred = structuredClone({b, bytes}, {transfer:[b]});
        if (!b.detached || transferred.bytes.buffer !== transferred.b ||
            transferred.bytes[0] !== 77) throw Error("transfer");
        for (const item of [b, bytes, view, Promise.resolve(), Symbol(), Object(Symbol())]) {
            try { structuredClone(item); throw Error("accepted invalid input"); }
            catch (e) { if (!(e instanceof DOMException) || e.name !== "DataCloneError") throw e; }
        }
    "#,
            "clone_buffers.mjs",
        )
        .unwrap();
}
