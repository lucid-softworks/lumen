use lumen_runtime::Runtime;

#[test]
fn structured_clone_platform() {
    Runtime::new().eval_module(r#"
        const response = new Response();
        Object.defineProperty(response, "secret", {enumerable: true, get() { throw Error("getter"); }});
        for (const value of [
            new Event("test"), new EventTarget(), response, new Request("https://example.com/"),
            new Headers(), {url: new URL("https://example.com/")}, [new URLSearchParams()],
            new Map([[response, 1]]), new Set([new Event("test")])
        ]) {
            try { structuredClone(value); throw Error("accepted platform object"); }
            catch (e) { if (e.name !== "DataCloneError") throw e; }
        }
        const record = {url: "https://example.com/", _listeners: new Map()};
        record.self = record;
        const copy = structuredClone(record);
        if (copy.self !== copy || copy.url !== record.url) throw Error("ordinary record");
    "#, "structured_clone_platform.mjs").unwrap();
}
