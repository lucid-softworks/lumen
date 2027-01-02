use lumen_runtime::Runtime;

#[test]
fn paths_are_returned_in_the_encoding_asked_for() {
    let dir = std::env::temp_dir().join(format!("lumen-fs-path-encoding-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("é")).unwrap();
    let source = format!(
        r#"
            import fs from "node:fs";
            import {{ join }} from "node:path";
            const dir = {dir:?};
            const link = join(dir, "link");
            fs.symlinkSync(join(dir, "é"), link, "junction");
            const created = join(dir, "new");
            fs.mkdirSync(created);

            const callback = (fn) => (...args) => new Promise((resolve, reject) =>
                fn(...args, (error, path) => error ? reject(error) : resolve(path)));
            const forms = (name, arg, expected) => [
                [`${{name}}Sync`, fs[`${{name}}Sync`], arg, expected],
                [name, callback(fs[name]), arg, expected],
                [`promises.${{name}}`, fs.promises[name], arg, expected],
            ];
            const real = fs.realpathSync(link);
            const target = fs.readlinkSync(link);
            const calls = [
                ...forms("realpath", link, real),
                ["realpathSync.native", fs.realpathSync.native, link, real],
                ["realpath.native", callback(fs.realpath.native), link, real],
                ...forms("readlink", link, target),
                ...forms("mkdtemp", join(created, "a-"), join(created, "a-")),
            ];
            for (const [name, fn, arg, expected] of calls) {{
                const isStart = name.includes("mkdtemp");
                for (const options of [undefined, null, "utf8", "buffer", "hex", "base64"]) {{
                    for (const given of [options, {{ encoding: options }}]) {{
                        const got = await fn(arg, given);
                        const text = options === "buffer" ? got.toString() : Buffer.from(got, options ?? "utf8").toString();
                        if (Buffer.isBuffer(got) !== (options === "buffer")) throw Error(`${{name}} ${{options}}: ${{typeof got}}`);
                        if (isStart ? !text.startsWith(expected) : text !== expected) throw Error(`${{name}} ${{options}}: ${{got}}`);
                    }}
                }}
                const before = fs.readdirSync(created).length;
                for (const [options, code] of [
                    ["nope", "ERR_INVALID_ARG_VALUE"], [{{ encoding: "nope" }}, "ERR_INVALID_ARG_VALUE"], [5, "ERR_INVALID_ARG_TYPE"],
                ]) {{
                    let failure;
                    try {{ await fn(arg, options); }} catch (error) {{ failure = error; }}
                    if (failure?.code !== code) throw Error(`${{name}} ${{options}}: ${{failure}}`);
                }}
                if (fs.readdirSync(created).length !== before) throw Error(`${{name}} created a directory`);
            }}

            // `remove` needs the path itself, whatever the encoding.
            for (const encoding of ["buffer", "hex"]) {{
                const before = fs.readdirSync(created).length;
                const sync = fs.mkdtempDisposableSync(join(created, "b-"), encoding);
                const later = await fs.promises.mkdtempDisposable(join(created, "c-"), {{ encoding }});
                for (const {{ path }} of [sync, later]) {{
                    const text = encoding === "hex" ? Buffer.from(path, "hex").toString() : path.toString();
                    if (!fs.statSync(text).isDirectory()) throw Error(`${{encoding}}: ${{path}}`);
                }}
                sync.remove();
                await later.remove();
                if (fs.readdirSync(created).length !== before) throw Error(`${{encoding}}: not removed`);
            }}
            "#
    );
    let mut runtime = Runtime::new();
    let result = runtime.eval_module(&source, "fs_path_encoding.mjs");
    let _ = std::fs::remove_dir_all(&dir);
    result.unwrap();
}

#[cfg(unix)]
#[test]
fn non_utf8_path_outputs_are_encoded_from_the_original_bytes() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let dir = std::env::temp_dir().join(format!("lumen-fs-path-bytes-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let name = b"file-\xff-\xe2\x82-\xf0\x9f\x8c\x8d";
    let file = dir.join(OsStr::from_bytes(name));
    let link = dir.join("link");
    if let Err(error) = std::fs::write(&file, b"test") {
        // As in fs_copy_byte_paths, some macOS filesystems disallow such names.
        std::fs::write(dir.join("control"), b"ok").unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        if cfg!(target_os = "macos") && matches!(error.raw_os_error(), Some(22 | 92)) {
            return;
        }
        panic!("native byte path: {error}");
    }
    std::os::unix::fs::symlink(OsStr::from_bytes(name), &link).unwrap();
    let canonical = std::fs::canonicalize(&file).unwrap();
    let source = format!(
        r#"
        import fs from "node:fs";
        const link = {link:?};
        const target = Buffer.from({name:?});
        const real = Buffer.from({real:?});
        const callback = (fn) => (...args) => new Promise((resolve, reject) =>
            fn(...args, (error, value) => error ? reject(error) : resolve(value)));
        // Expected output bytes and their encodings come from Node.js 26.15.1's
        // readlink, realpath.native and promises.realpath.
        const forms = [
            ["readlinkSync", fs.readlinkSync, target],
            ["readlink", callback(fs.readlink), target],
            ["promises.readlink", fs.promises.readlink, target],
            ["realpathSync.native", fs.realpathSync.native, real],
            ["realpath.native", callback(fs.realpath.native), real],
            ["promises.realpath", fs.promises.realpath, real],
            // Lumen's non-native aliases use the same OS-backed canonicalization.
            ["realpathSync", fs.realpathSync, real],
            ["realpath", callback(fs.realpath), real],
        ];
        for (const [label, fn, bytes] of forms) {{
            for (const enc of [undefined, null, "buffer", "utf8", "hex", "base64", "latin1", "ascii", "utf16le", "base64url"]) {{
                const expected = enc === "buffer" ? bytes : bytes.toString(enc ?? "utf8");
                for (const options of [enc, {{ encoding: enc }}]) {{
                    const result = await fn(link, options);
                    if (enc === "buffer") {{
                        if (!Buffer.isBuffer(result) || result.toString("hex") !== bytes.toString("hex"))
                            throw Error(label + ": " + result.toString("hex"));
                    }} else if (result !== expected) {{
                        throw Error(label + " " + enc + ": " + result);
                    }}
                }}
            }}
        }}
        "#,
        real = canonical.as_os_str().as_bytes(),
    );
    let result = Runtime::new()
        .eval_module(&source, "fs_path_bytes.mjs")
        .map(|_| ());
    std::fs::remove_dir_all(&dir).unwrap();
    result.unwrap();
}
