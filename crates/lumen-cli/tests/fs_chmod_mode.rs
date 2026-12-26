#![cfg(unix)]

use std::process::Command;

#[test]
fn chmod_parses_octal_strings_and_rejects_bad_modes() {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            const fs = require("node:fs");
            const os = require("node:os");
            const path = require("node:path");
            const dir = fs.mkdtempSync(path.join(os.tmpdir(), "lumen-chmod-mode-"));
            const file = path.join(dir, "file");
            fs.writeFileSync(file, "x");
            const fd = fs.openSync(file, "r+");
            const callback = (call) => new Promise((resolve, reject) =>
                call((error) => error ? reject(error) : resolve()));
            (async () => {
                const handle = await fs.promises.open(file, "r+");
                const calls = {
                    chmodSync: (mode) => fs.chmodSync(file, mode),
                    fchmodSync: (mode) => fs.fchmodSync(fd, mode),
                    chmod: (mode) => callback((done) => fs.chmod(file, mode, done)),
                    fchmod: (mode) => callback((done) => fs.fchmod(fd, mode, done)),
                    "promises.chmod": (mode) => fs.promises.chmod(file, mode),
                    "FileHandle.chmod": (mode) => handle.chmod(mode),
                };
                // Only macOS has lchmod.
                if (process.platform === "darwin") {
                    calls.lchmodSync = (mode) => fs.lchmodSync(file, mode);
                }
                const current = () => fs.statSync(file).mode & 0o7777;
                for (const [name, call] of Object.entries(calls)) {
                    for (const [mode, expected] of [["755", 0o755], ["0600", 0o600], [0o640, 0o640], [0, 0]]) {
                        fs.chmodSync(file, 0o644);
                        await call(mode);
                        if (current() !== expected) {
                            throw Error(`${name} with ${mode}: ${current().toString(8)}, expected ${expected.toString(8)}`);
                        }
                    }
                    // A bad mode throws and leaves the permissions alone.
                    fs.chmodSync(file, 0o644);
                    for (const [mode, code] of [
                        ["9z", "ERR_INVALID_ARG_VALUE"], ["", "ERR_INVALID_ARG_VALUE"],
                        [-1, "ERR_OUT_OF_RANGE"], [1.5, "ERR_OUT_OF_RANGE"], [2 ** 32, "ERR_OUT_OF_RANGE"],
                        [true, "ERR_INVALID_ARG_TYPE"], [undefined, "ERR_INVALID_ARG_TYPE"], [null, "ERR_INVALID_ARG_TYPE"],
                    ]) {
                        let error;
                        try { await call(mode); } catch (e) { error = e; }
                        if (error?.code !== code) throw Error(`${name} with ${mode}: ${error}, expected ${code}`);
                        if (current() !== 0o644) throw Error(`${name} with ${mode} changed the mode`);
                    }
                }
                await handle.close();
                console.log("ok");
            })().finally(() => {
                fs.closeSync(fd);
                fs.rmSync(dir, { recursive: true });
            });
        "#,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "ok");
}
