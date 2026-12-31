use lumen_runtime::Runtime;

#[test]
fn blob_endings() {
    Runtime::new()
        .eval_module(
            r#"
            const input = "a\r\nb\rc\n";
            const newline = ["windows","win32"].includes(process.platform) ? "\r\n" : "\n";
            if (await new Blob([input]).text() !== input) throw Error("default");
            const blob = new Blob([input, Uint8Array.of(13), new Blob(["\r"]), "\r", "\n"], {endings:"native"});
            const expected = ["a","b","c",""].join(newline) + "\r\r" + newline + newline;
            if (await blob.text() !== expected || blob.size !== expected.length) throw Error("endings");
            try { new Blob([], {endings:"other"}); throw Error("accepted invalid endings"); }
            catch (err) { if (!(err instanceof TypeError)) throw err; }
            "#,
            "blob_endings.mjs",
        )
        .unwrap();
}
