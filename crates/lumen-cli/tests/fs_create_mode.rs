#![cfg(unix)]

use std::process::Command;

#[test]
fn files_and_directories_are_created_with_the_requested_mode() {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            const fs = require("node:fs");
            const os = require("node:os");
            const path = require("node:path");
            process.umask(0o022);
            const dir = fs.mkdtempSync(path.join(os.tmpdir(), "lumen-create-mode-"));
            const at = (name) => path.join(dir, name);
            const check = (name, expected) => {
                const mode = fs.statSync(at(name)).mode & 0o777;
                if (mode !== expected) throw Error(`${name}: ${mode.toString(8)}, expected ${expected.toString(8)}`);
            };
            (async () => {
                fs.writeFileSync(at("write"), "x", { mode: 0o600 });
                check("write", 0o600);
                fs.writeFileSync(at("octal string"), "x", { mode: "700" });
                check("octal string", 0o700);
                fs.appendFileSync(at("append"), "x", { mode: 0o600 });
                check("append", 0o600);
                await fs.promises.writeFile(at("promise"), "x", { mode: 0o600 });
                check("promise", 0o600);
                await new Promise((resolve, reject) =>
                    fs.writeFile(at("callback"), "x", { mode: 0o600 }, (e) => e ? reject(e) : resolve()));
                check("callback", 0o600);
                fs.mkdirSync(at("directory"), { mode: 0o700 });
                check("directory", 0o700);
                fs.mkdirSync(at("mode argument"), 0o700);
                check("mode argument", 0o700);
                fs.mkdirSync(at("parent/child"), { recursive: true, mode: 0o711 });
                check("parent", 0o711);
                check("parent/child", 0o711);

                // The umask still applies, and an existing file keeps its mode.
                fs.writeFileSync(at("umask"), "x", { mode: 0o666 });
                check("umask", 0o644);
                fs.writeFileSync(at("umask"), "y", { mode: 0o600 });
                check("umask", 0o644);
                fs.writeFileSync(at("default"), "x");
                check("default", 0o644);
                fs.mkdirSync(at("default directory"));
                check("default directory", 0o755);
                console.log("ok");
            })().finally(() => fs.rmSync(dir, { recursive: true }));
        "#,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "ok");
}
