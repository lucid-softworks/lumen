use lumen_runtime::Runtime;

#[test]
fn fs_blob_changes() {
    Runtime::new()
        .eval_module(
            r#"
            import fs from "node:fs";
            import os from "node:os";
            import path from "node:path";
            const dir = fs.mkdtempSync(path.join(os.tmpdir(), "lumen-blob-"));
            const file = path.join(dir, "blob.txt");
            try {
                fs.writeFileSync(file, "hello");
                const blob = await fs.openAsBlob(file, { type: "text/plain" });
                if (blob.type !== "text/plain" || await blob.text() !== "hello") throw Error("snapshot");
                const first = await blob.stream().getReader().read();
                if (first.done || first.value.length !== 5) throw Error("stream");
                const slice = blob.slice(1);
                const reader = blob.stream().getReader();
                fs.writeFileSync(file, "changed");
                for (const read of [() => blob.text(), () => blob.bytes(), () => blob.arrayBuffer(),
                                    () => slice.text(), () => reader.read()]) {
                    let caught;
                    try { await read(); } catch (e) { caught = e; }
                    if (caught?.name !== "NotReadableError") throw Error("stale read: " + caught);
                }
                const next = await fs.openAsBlob(file);
                fs.unlinkSync(file);
                let deletedFileRejected = false;
                try { await next.text(); } catch (e) {
                    if (e.name === "NotReadableError") deletedFileRejected = true;
                }
                if (!deletedFileRejected) throw Error("deleted file");
            } finally {
                fs.rmSync(dir, { recursive: true, force: true });
            }
            "#,
            "fs_blob_changes.mjs",
        )
        .unwrap();
}
