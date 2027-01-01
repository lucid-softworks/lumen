use lumen_runtime::Runtime;

#[test]
fn structured_clone_transfer() {
    Runtime::new().eval_module(r#"
        const a = new ArrayBuffer(4);
        const b = new ArrayBuffer(4);
        let reads = 0;
        const value = {get x() { reads++; return 1; }};
        for (const entry of [{}, a, a.sliceToImmutable(), Object.create(ArrayBuffer.prototype), new Uint8Array(a)]) {
            try { structuredClone(value, {transfer: [a, entry]}); throw Error("accepted invalid list"); }
            catch (e) { if (e.name !== "DataCloneError") throw e; }
            if (reads || a.byteLength !== 4) throw Error("validation side effects");
        }
        const marker = Error("marker");
        try { structuredClone({get x() { throw marker; }}, {transfer: [a]}); }
        catch (e) { if (e !== marker) throw e; }
        try {
            structuredClone({get x() { b.transfer(); }}, {transfer: [a, b]});
            throw Error("accepted detached buffer");
        } catch (e) { if (e.name !== "DataCloneError") throw e; }
        if (a.byteLength !== 4) throw Error("partial transfer");
        Object.defineProperty(a, "detached", {get() { throw marker; }});
        const copy = structuredClone({value, a}, {transfer: [a]});
        if (reads !== 1 || a.byteLength || copy.a.byteLength !== 4) throw Error("transfer");
    "#, "structured_clone_transfer.mjs").unwrap();
}
