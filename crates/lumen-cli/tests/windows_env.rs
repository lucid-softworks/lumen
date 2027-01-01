#![cfg(windows)]

fn run(script: &str) -> Vec<String> {
    // Isolate process-wide environment changes from the test runner.
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .env("Lumen_Start", "start")
        .args(["-e", script])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    text.lines().map(str::to_owned).collect()
}

#[test]
fn any_spelling_finds_a_variable() {
    let lines = run(r#"
        const { env } = process;
        console.log(env.LUMEN_START, env.lumen_start, "LUMEN_start" in env, Object.hasOwn(env, "lumen_START"));
        console.log(JSON.stringify(Object.getOwnPropertyDescriptor(env, "lumen_start")));
        console.log(env.Path === env.PATH, typeof env.pAtH);
        console.log(env.lumen_other, "lumen_other" in env, Object.hasOwn(env, "lumen_other"));
        console.log(typeof env.toString, env.TOSTRING, Symbol("LUMEN_START") in env);
    "#);
    assert_eq!(
        lines,
        [
            "start start true true",
            r#"{"value":"start","writable":true,"enumerable":true,"configurable":true}"#,
            "true string",
            "undefined false false",
            "function undefined false",
        ]
    );
}

#[test]
fn changes_keep_the_first_spelling() {
    let lines = run(r#"
        const { env } = process;
        const names = () => Object.keys(env).filter(name => /^lumen_/i.test(name)).join();
        const child = () => require("child_process").execSync("set lumen_ & ver > nul").toString().trim();
        env.LUMEN_START = "changed";
        console.log(names(), env.Lumen_Start, child());
        console.log(delete env.lumen_start, names() === "", env.Lumen_Start, child() === "");
        env.lumen_START = "again";
        env.LUMEN_START += "!";
        console.log(names(), env.Lumen_Start, child());
        Object.defineProperty(env, "Lumen_Start", { value: "defined", writable: true, enumerable: true, configurable: true });
        console.log(names(), env.LUMEN_START);
    "#);
    assert_eq!(
        lines,
        [
            "Lumen_Start changed Lumen_Start=changed",
            "true true undefined true",
            "lumen_START again! lumen_START=again!",
            "lumen_START defined",
        ]
    );
}

#[test]
fn letters_fold_one_to_one() {
    let lines = run(r#"
        const { env } = process;
        env["lumen_\u00e9"] = "e";
        env["lumen_\u00df"] = "s";
        env["lumen_i"] = "i";
        console.log(env["LUMEN_\u00c9"], env["LUMEN_SS"], env["LUMEN_\u00df"], env["LUMEN_I"], env["lumen_\u0131"]);
    "#);
    assert_eq!(lines, ["e undefined s i undefined"]);
}

/// Node documents that a worker's copy of `process.env` is case-sensitive on Windows.
#[test]
fn a_worker_copy_is_case_sensitive() {
    let lines = run(r#"
        const { Worker } = require("worker_threads");
        new Worker("console.log(process.env.Lumen_Start, process.env.LUMEN_START)", { eval: true });
    "#);
    assert_eq!(lines, ["start undefined"]);
}
