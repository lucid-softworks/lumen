use std::process::Command;

#[test]
fn async_stack() {
    let path = std::env::temp_dir().join(format!("async_stack-{}.cjs", std::process::id()));
    std::fs::write(
        &path,
        r#"
async function thrower(){await null;throw new Error("boom")}
function viaResolve(){return new Promise((resolve,reject)=>thrower().then(resolve,reject))}
async function getUser(forward){return await (forward ? viaResolve() : thrower())}
async function run(forward){await getUser(forward)}
let seen = 0;
for (const forward of [false,true]) run(forward).catch(e => {
  if (!e.stack.includes("at thrower\n    at async getUser\n    at async run")) console.log(e.stack);
  if (++seen === 2) console.log("ok");
});
"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .arg(&path)
        .output()
        .unwrap();
    std::fs::remove_file(path).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "ok");
}

#[test]
fn async_frames_share_the_stack_trace_limit() {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            Error.stackTraceLimit = 2;
            async function leaf() { await null; throw new Error("boom") }
            async function middle() { await leaf() }
            async function outer() { await middle() }
            outer().catch(e => console.log(e.stack));
        "#,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        "Error: boom\n    at leaf\n    at async middle"
    );
}
