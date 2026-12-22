use lumen_runtime::Runtime;

#[test]
fn accounts_for_file_bytes_and_counts_each_backing_store_once() {
    Runtime::new()
        .eval_module(
            r#"
            const { estimateShallowMemoryUsageOf: shallow, heapStats } = require("bun:jsc");
            const extra = () => heapStats().extraMemorySize;
            const backing = new ArrayBuffer(16384);
            const live = extra();
            const first = new Uint8Array(backing);
            const second = new DataView(backing);
            if (extra() !== live || first.byteLength !== second.byteLength)
                throw Error("views must not count the same backing twice");
            const before = extra();
            const hold = new ArrayBuffer(65536);
            if (extra() < before + hold.byteLength) throw Error("missing new backing store");

            const sharedBefore = extra();
            const shared = new SharedArrayBuffer(8192);
            const sharedView = new Uint8Array(shared);
            if (extra() - sharedBefore !== sharedView.byteLength)
                throw Error("shared storage counted more than once or not at all");

            const small = new File(["short"], "f.txt");
            const big = new File(["a".repeat(200000)], "f.txt");
            if (shallow(big) - shallow(small) !== big.size - small.size)
                throw Error("file estimate ignores owned payload");
            const body = '--b\r\nContent-Disposition: form-data; name="f"; filename="f.txt"\r\n\r\n' +
                "a".repeat(200000) + "\r\n--b--\r\n";
            const request = new Request("https://example.test/", {
                method: "POST", headers: {"Content-Type": "multipart/form-data; boundary=b"}, body
            });
            const file = (await request.formData()).get("f");
            if (file.size !== big.size || shallow(file) !== shallow(big))
                throw Error("multipart File omitted its backing");
            Object.defineProperty(big, "size", { get() { throw Error("user size getter"); } });
            if (shallow(big) < 200000) throw Error("overridden size hides backing");
            if (!Number.isFinite(shallow(Object.create(Blob.prototype))))
                throw Error("a prototype alone is not a backing store");
            "#,
            "bun-jsc-file-memory.mjs",
        )
        .unwrap();
}
