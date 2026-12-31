#![cfg(unix)]

use std::process::Command;

#[test]
fn spawn_sync_returns_launch_failures_in_the_result() {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            const { spawnSync } = require("node:child_process");
            const fs = require("node:fs");
            const os = require("node:os");
            const path = require("node:path");
            const dir = fs.mkdtempSync(path.join(os.tmpdir(), "lumen-spawn-errors-"));
            try {
                const file = path.join(dir, "regular");
                fs.writeFileSync(file, "");
                const loop = path.join(dir, "loop");
                fs.symlinkSync(loop, loop);
                for (const [expected, ...args] of [
                    ["ENOENT", path.join(dir, "missing")],
                    ["EACCES", file],
                    ["E2BIG", "echo", ["x".repeat(4 * 1024 * 1024)]],
                    ["ENOTDIR", "echo", [], { cwd: file }],
                    ["ELOOP", loop],
                    ["ENAMETOOLONG", "/" + "x".repeat(300)],
                ]) {
                    const { status, pid, output, error } = spawnSync(...args);
                    const ok = status === null && pid === 0 && output === null && error?.code === expected
                        && error.errno === -os.constants.errno[expected]
                        && error.syscall === `spawnSync ${args[0]}` && error.path === args[0];
                    if (!ok) throw Error(`expected ${expected}, got ${status} ${error?.code} ${error?.errno}`);
                }
                // A bad argument is still thrown.
                let thrown = false;
                try { spawnSync("echo", ["a\0b"]); } catch { thrown = true; }
                if (!thrown) throw Error("an argument with a NUL byte was accepted");
                // So is an error of the caller's own getter, even one that has a code.
                const sentinel = Object.assign(new Error("getter"), { code: "CUSTOM" });
                let caught;
                try { spawnSync("echo", [], { get cwd() { throw sentinel; } }); } catch (error) { caught = error; }
                if (caught !== sentinel) throw Error(`the getter error was hidden: ${caught}`);
            } finally {
                fs.rmSync(dir, { recursive: true });
            }
            console.log("ok");
        "#,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "ok");
}
