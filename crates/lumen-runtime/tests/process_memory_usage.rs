use lumen_runtime::Runtime;

#[test]
fn memory_usage_counts_retained_backing_stores_not_views() {
    Runtime::new()
        .eval_module(
            r#"
            const memory = () => process.memoryUsage();
            Bun.gc(true);
            const before = memory();
            const bytes = new Uint8Array(4 * 1024 * 1024);
            bytes.fill(42);
            globalThis.kept = bytes;
            const allocated = memory();
            if (allocated.arrayBuffers - before.arrayBuffers !== bytes.byteLength
                || allocated.external - before.external < bytes.byteLength)
                throw Error("private typed-array bytes missing from process.memoryUsage()");

            globalThis.views = [new DataView(bytes.buffer), bytes.subarray(1)];
            const aliased = memory();
            if (aliased.arrayBuffers !== allocated.arrayBuffers || aliased.external !== allocated.external)
                throw Error("views over the same backing store were counted twice");

            Bun.gc(true);
            const retained = memory();
            if (retained.arrayBuffers < bytes.byteLength || retained.external < bytes.byteLength
                || bytes[0] !== 42 || views[1][0] !== 42)
                throw Error("retained storage was lost after collecting");
            "#,
            "process-memory-usage.mjs",
        )
        .unwrap();
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn rss_samples_do_not_collect_full_process_metrics() {
    Runtime::new()
        .eval_module(
            r#"
            const rss = process.memoryUsage.rss;
            Object.defineProperty(process, "_nativeMetrics", {
                value() { throw Error("unexpected full metrics query"); }
            });
            for (let i = 0; i < 10; i++) {
                const bytes = rss();
                if (!Number.isSafeInteger(bytes) || bytes <= 0) throw Error("invalid RSS");
            }
            "#,
            "rss.mjs",
        )
        .unwrap();
}
