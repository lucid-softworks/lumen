use std::process::Command;

#[test]
fn vm_timeout() {
    let path = std::env::temp_dir().join(format!("vm_timeout-{}.cjs", std::process::id()));
    std::fs::write(
        &path,
        r#"
const vm = require("node:vm");
for (const code of ["const end=Date.now()+250; while(Date.now()<end){}",
                    "new RegExp('^(a+)+$', 'i').test('a'.repeat(1000)+'!')"]) {
  try { new vm.Script(code).runInNewContext({}, {timeout: 5}); throw Error("missed timeout"); }
  catch (e) { if (e.code !== "ERR_SCRIPT_EXECUTION_TIMEOUT") throw e; }
}
if (vm.runInNewContext("42", {}, {timeout: 500}) !== 42) throw Error("stale deadline");
console.log("ok");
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
