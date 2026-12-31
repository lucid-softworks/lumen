use std::process::Command;

#[test]
fn vm_lookup() {
    let path = std::env::temp_dir().join(format!("vm_lookup-{}.cjs", std::process::id()));
    std::fs::write(
        &path,
        r#"
const vm = require("node:vm");
const proto = {};
const ctx = vm.createContext(Object.create(proto));
const read = new vm.Script("Math.abs(-7)");
function check(expected) {
  if (read.runInContext(ctx) !== expected) throw Error("stale lookup");
}
check(7);
ctx.Math = {abs: () => 8};
check(8);
delete ctx.Math;
let calls = 0;
Object.defineProperty(proto, "Math", {get(){ calls++; return {abs: () => 9} }, configurable:true});
check(9); check(9);
if (calls !== 2) throw Error("cached getter");
delete proto.Math;
const saved = globalThis.Math;
globalThis.Math = {abs: () => 10};
check(10);
globalThis.Math = saved;
check(7);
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
