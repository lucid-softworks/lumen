#[cfg(all(target_os = "linux", target_env = "gnu", target_arch = "x86_64"))]
#[test]
fn native_getenv_observes_process_env_changes() {
    // Isolate process-wide environment changes from the test runner.
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .env("LANG", "C")
        .env_remove("LUMEN_ENV_TEST")
        .args([
            "-e",
            r#"
            const { dlopen, FFIType, CString } = require("bun:ffi");
            const lib = dlopen("libc.so.6", {
                getenv: { args: [FFIType.cstring], returns: FFIType.ptr }
            });
            function read(key) {
                const p = lib.symbols.getenv(Buffer.from(key + "\0"));
                console.log(key, process.env[key], p ? new CString(p).toString() : null);
            }
            read("LANG");
            process.env.LUMEN_ENV_TEST = "hello";
            read("LUMEN_ENV_TEST");
            process.env.LUMEN_ENV_TEST = 42;
            console.log(typeof process.env.LUMEN_ENV_TEST);
            read("LUMEN_ENV_TEST");
            delete process.env.LUMEN_ENV_TEST;
            read("LUMEN_ENV_TEST");
        "#,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "LANG C C\nLUMEN_ENV_TEST hello hello\nstring\nLUMEN_ENV_TEST 42 42\nLUMEN_ENV_TEST undefined null\n"
    );
}

// Pass only synthetic test values to an isolated CLI child.
#[test]
fn native_env_and_argv_preserve_scalar_urls() {
    let path = std::env::temp_dir().join(format!("lumen-env-scalars-{}.mjs", std::process::id()));
    std::fs::write(&path, include_str!("fixtures/process_env_scalars.mjs")).unwrap();
    let value = "http://e.com/\u{10ffff}";
    for tier in ["interp", "bytecode", "jit"] {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
            .env_clear()
            .env("LUMEN_BOUNDARY_URL", value)
            .env("LUMEN_BOUNDARY_\u{10ffff}", value)
            .arg(format!("--tier={tier}"))
            .arg("--tier-threshold=0")
            .arg(&path)
            .arg(value)
            .output()
            .unwrap();
        assert!(output.status.success(), "tier={tier}: {output:?}");
    }
    std::fs::remove_file(path).unwrap();
}

#[cfg(all(target_os = "linux", target_env = "gnu", target_arch = "x86_64"))]
#[test]
fn native_env_scalar_set_and_remove_use_external_utf8() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .env_clear()
        .args([
            "-e",
            r#"
            const assert = require("node:assert/strict");
            const { dlopen, FFIType, CString } = require("bun:ffi");
            const lib = dlopen("libc.so.6", {
                getenv: { args: [FFIType.cstring], returns: FFIType.ptr }
            });
            const key = "LUMEN_BOUNDARY_" + "\u{10ffff}";
            const pointer = () => lib.symbols.getenv(Buffer.from(key + "\0"));
            process.env[key] = "\u{10ffff}\ud800";
            const p = pointer();
            assert.ok(p);
            assert.deepEqual(
                [...new Uint8Array(new CString(p, 0, 7).arrayBuffer)],
                [0xf4,0x8f,0xbf,0xbf,0xef,0xbf,0xbd]
            );
            delete process.env[key];
            assert.equal(!!pointer(), false);
            lib.close();
            "#,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

// Raw executable paths remain round-trippable to native child launch APIs.
#[cfg(unix)]
#[test]
fn native_executable_scalar_path_still_launches_children() {
    let temp = std::env::temp_dir().join(format!("lumen-exec-scalars-{}", std::process::id()));
    std::fs::create_dir_all(&temp).unwrap();
    let executable = temp.join("lumen-\u{10ffff}");
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_lumen-cli"), &executable).unwrap();
    let output = std::process::Command::new(&executable)
        .env_clear()
        .args([
            "-e",
            r#"
            const assert = require("node:assert/strict");
            const { execFileSync } = require("node:child_process");
            assert.equal(process.argv[0], process.execPath);
            assert.equal(process.argv0, process.execPath);
            for (const file of [process.execPath, process.argv[0]]) {
                assert.equal(execFileSync(file, ["-e", "console.log(42)"],
                    {encoding:"utf8"}).trim(), "42");
            }
            "#,
        ])
        .output()
        .unwrap();
    std::fs::remove_dir_all(temp).unwrap();
    assert!(output.status.success(), "{output:?}");
}
