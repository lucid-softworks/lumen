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

#[cfg(unix)]
#[test]
fn names_that_differ_in_case_are_separate() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            process.env.Lumen_Case = "first";
            process.env.LUMEN_CASE = "second";
            delete process.env.lumen_case;
            console.log(process.env.Lumen_Case, process.env.LUMEN_CASE, "lumen_case" in process.env);
        "#,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "first second false\n"
    );
}
