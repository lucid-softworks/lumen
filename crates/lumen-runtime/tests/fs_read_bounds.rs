use lumen_runtime::{Runtime, Value};

#[test]
fn fs_read_apis_reject_oversized_and_out_of_range_lengths() {
    let path =
        std::env::temp_dir().join(format!("lumen-fs-read-bounds-{}.txt", std::process::id()));
    std::fs::write(&path, "A".repeat(64)).unwrap();

    let source = r#"
        import fs from 'node:fs';
        const path = PATH_ARG;
        const fd = fs.openSync(path, 'r');
        const handle = await fs.promises.open(path, 'r');
        const results = [];

        try {
            for (const n of [10, 2 ** 32, 2 ** 32 + 10, 65, -1, Number.NaN]) {
                const buf = Buffer.alloc(64);
                try {
                    results.push(['sync', n, fs.readSync(fd, buf, 0, n, 0)]);
                } catch (e) {
                    results.push(['sync', n, e.name, e.code]);
                }

                await new Promise((resolve) => {
                    try {
                        fs.read(fd, buf, 0, n, 0, (e, count) => {
                            results.push(['cb', n, e ? [e.name, e.code] : count]);
                            resolve();
                        });
                    } catch (e) {
                        results.push(['cb', n, [e.name, e.code]]);
                        resolve();
                    }
                });

                try {
                    const out = await handle.read(buf, 0, n, 0);
                    results.push(['handle', n, out.bytesRead]);
                } catch (e) {
                    results.push(['handle', n, e.name, e.code]);
                }
            }

            const small = Buffer.alloc(64);
            try {
                fs.readSync(fd, small, 1, 64, 0);
                results.push(['offset+len', 'unexpected-pass']);
            } catch (e) {
                results.push(['offset+len', e.name, e.code]);
            }

            try {
                fs.readSync(fd, small, { offset: 0, length: 2 ** 32, position: 0 });
                results.push(['opts-sync', 'unexpected-pass']);
            } catch (e) {
                results.push(['opts-sync', e.name, e.code]);
            }

            try {
                await handle.read({ buffer: small, offset: 0, length: 2 ** 32, position: 0 });
                results.push(['opts-handle', 'unexpected-pass']);
            } catch (e) {
                results.push(['opts-handle', e.name, e.code]);
            }

            try {
                fs.readSync(fd, small, 1.5, 1, 0);
                results.push(['frac-offset', 'unexpected-pass']);
            } catch (e) {
                results.push(['frac-offset', e.name, e.code]);
            }

            results.push(['zero', fs.readSync(fd, small, 64, 0, 0)]);
        } finally {
            await handle.close();
            fs.closeSync(fd);
        }

        export default JSON.stringify(results);
    "#
    .replace("PATH_ARG", &format!("{:?}", path.to_string_lossy()));

    let mut runtime = Runtime::new();
    let result = runtime.eval_module(&source, "fs-read-bounds.mjs");
    let _ = std::fs::remove_file(&path);

    let mut module = result.unwrap();
    let expected = concat!(
        r#"[["sync",10,10],["cb",10,10],["handle",10,10],"#,
        r#"["sync",4294967296,"RangeError","ERR_OUT_OF_RANGE"],"#,
        r#"["cb",4294967296,["RangeError","ERR_OUT_OF_RANGE"]],"#,
        r#"["handle",4294967296,"RangeError","ERR_OUT_OF_RANGE"],"#,
        r#"["sync",4294967306,"RangeError","ERR_OUT_OF_RANGE"],"#,
        r#"["cb",4294967306,["RangeError","ERR_OUT_OF_RANGE"]],"#,
        r#"["handle",4294967306,"RangeError","ERR_OUT_OF_RANGE"],"#,
        r#"["sync",65,"RangeError","ERR_OUT_OF_RANGE"],"#,
        r#"["cb",65,["RangeError","ERR_OUT_OF_RANGE"]],"#,
        r#"["handle",65,"RangeError","ERR_OUT_OF_RANGE"],"#,
        r#"["sync",-1,"RangeError","ERR_OUT_OF_RANGE"],"#,
        r#"["cb",-1,["RangeError","ERR_OUT_OF_RANGE"]],"#,
        r#"["handle",-1,"RangeError","ERR_OUT_OF_RANGE"],"#,
        r#"["sync",null,"RangeError","ERR_OUT_OF_RANGE"],"#,
        r#"["cb",null,["RangeError","ERR_OUT_OF_RANGE"]],"#,
        r#"["handle",null,"RangeError","ERR_OUT_OF_RANGE"],"#,
        r#"["offset+len","RangeError","ERR_OUT_OF_RANGE"],"#,
        r#"["opts-sync","RangeError","ERR_OUT_OF_RANGE"],"#,
        r#"["opts-handle","RangeError","ERR_OUT_OF_RANGE"],"#,
        r#"["frac-offset","RangeError","ERR_OUT_OF_RANGE"],"#,
        r#"["zero",0]]"#,
    );
    match module.get("default").unwrap() {
        Value::Str(s) => assert_eq!(&*s, expected),
        _ => panic!("expected string export"),
    }
}

#[test]
fn fs_read_apis_use_view_byte_bounds_and_preserve_position() {
    let path =
        std::env::temp_dir().join(format!("lumen-fs-read-view-{}.txt", std::process::id()));
    std::fs::write(&path, "ABCDWXYZ").unwrap();

    let source = r#"
        import fs from 'node:fs';
        const path = PATH_ARG;
        const asText = (bytes) => Buffer.from(bytes).toString('utf8');
        const readCb = (fd, buf, offset, length, position) =>
            new Promise((resolve, reject) => {
                try {
                    fs.read(fd, buf, offset, length, position, (err, bytesRead) => {
                        if (err) reject(err);
                        else resolve(bytesRead);
                    });
                } catch (err) {
                    reject(err);
                }
            });

        const results = [];
        for (const mode of ['sync', 'cb', 'handle']) {
            const fd = mode === 'handle' ? null : fs.openSync(path, 'r');
            const handle = mode === 'handle' ? await fs.promises.open(path, 'r') : null;
            const doRead = async (buf, offset, length, position) => {
                if (mode === 'sync') return fs.readSync(fd, buf, offset, length, position);
                if (mode === 'cb') return await readCb(fd, buf, offset, length, position);
                return (await handle.read(buf, offset, length, position)).bytesRead;
            };

            try {
                const raw16 = new Uint8Array(8).fill(0x78);
                const u16 = new Uint16Array(raw16.buffer, 2, 2);
                const n16 = await doRead(u16, 0, 4, null);

                const rawDv = new Uint8Array(8).fill(0x78);
                const dv = new DataView(rawDv.buffer, 2, 4);
                let fiveErr = null;
                try {
                    await doRead(dv, 0, 5, null);
                } catch (e) {
                    fiveErr = [e.name, e.code];
                }
                const afterReject = asText(rawDv);
                const nDv = await doRead(dv, 0, null, null);

                results.push([mode, n16, asText(raw16), fiveErr, afterReject, nDv, asText(rawDv)]);
            } finally {
                if (handle) await handle.close();
                if (fd !== null) fs.closeSync(fd);
            }
        }

        export default JSON.stringify(results);
    "#
    .replace("PATH_ARG", &format!("{:?}", path.to_string_lossy()));

    let mut runtime = Runtime::new();
    let result = runtime.eval_module(&source, "fs-read-view-bounds.mjs");
    let _ = std::fs::remove_file(&path);

    let mut module = result.unwrap();
    let expected = concat!(
        r#"[["sync",4,"xxABCDxx",["RangeError","ERR_OUT_OF_RANGE"],"xxxxxxxx",4,"xxWXYZxx"],"#,
        r#"["cb",4,"xxABCDxx",["RangeError","ERR_OUT_OF_RANGE"],"xxxxxxxx",4,"xxWXYZxx"],"#,
        r#"["handle",4,"xxABCDxx",["RangeError","ERR_OUT_OF_RANGE"],"xxxxxxxx",4,"xxWXYZxx"]]"#,
    );
    match module.get("default").unwrap() {
        Value::Str(s) => assert_eq!(&*s, expected),
        _ => panic!("expected string export"),
    }
}
