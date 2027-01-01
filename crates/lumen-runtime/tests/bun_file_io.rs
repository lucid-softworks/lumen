use lumen_runtime::Runtime;

#[test]
fn bun_file_chunks_and_file_copies() {
    Runtime::new()
        .eval_module(
            r#"
            import fs from "node:fs";
            import os from "node:os";
            import path from "node:path";
            const dir = fs.mkdtempSync(path.join(os.tmpdir(), "lumen-bun-file-"));
            const src = path.join(dir, "source");
            const dst = path.join(dir, "dest");
            const file = Bun.file(src);
            try {
                const input = Buffer.from([1, 0, 3, 255, 5, 6, 7]);
                fs.writeFileSync(src, input);
                const reader = file.stream(3).getReader();
                const parts = await Promise.all([reader.read(), reader.read(), reader.read(), reader.read()]);
                if (!parts[3].done || parts[0].value.length !== 3 || parts[2].value.length !== 1)
                    throw Error("chunk boundaries");
                if (!Buffer.concat(parts.slice(0, 3).map(p => p.value)).equals(input))
                    throw Error("incorrect data");
                const early = file.stream(1).getReader();
                if ((await early.read()).value.length !== 1) throw Error("first chunk");
                await early.cancel();
                fs.writeFileSync(dst, "much longer than source");
                if (await Bun.write(Bun.file(dst), file) !== input.length ||
                    !fs.readFileSync(dst).equals(input)) throw Error("overwrite");
                if (await Bun.write(src, file) !== input.length ||
                    !fs.readFileSync(src).equals(input)) throw Error("same path");
                if (process.platform !== "win32") {
                    const alias = path.join(dir, "alias");
                    fs.linkSync(src, alias);
                    if (await Bun.write(alias, file) !== input.length ||
                        !fs.readFileSync(src).equals(input)) throw Error("same inode");
                }
                fs.writeFileSync(src, "");
                if (!(await file.stream().getReader().read()).done) throw Error("empty stream");
                if (await Bun.write(dst, file) !== 0 || fs.statSync(dst).size) throw Error("empty copy");
                fs.unlinkSync(src);
                let errors = 0;
                try { await file.stream().getReader().read(); } catch(e) { if(e.code === "ENOENT") errors++; }
                try { await Bun.write(dst, file); } catch(e) { if(e.code === "ENOENT") errors++; }
                if (errors !== 2) throw Error("missing source");
            } finally { fs.rmSync(dir, {recursive: true, force: true}); }
            "#,
            "bun_file_io.mjs",
        )
        .unwrap();
}
