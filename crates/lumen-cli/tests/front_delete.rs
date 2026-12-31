use std::process::Command;

#[test]
fn front_delete() {
    let path = std::env::temp_dir().join(format!("front_delete-{}.cjs", std::process::id()));
    std::fs::write(&path, r#"
const obj = Object.create(null);
for (let i=0;i<500;i++) obj["k"+i]=i;
for (let i=0;i<300;i++) {
  delete obj["k"+i];
  if (obj["k"+(i+1)] !== i+1 || "k0" in obj) throw Error("lost key");
}
delete obj.k310;
obj.k0 = 99;
const keys = Object.keys(obj);
if (keys.length!==200 || keys[0]!=="k300" || keys[199]!=="k0" || obj.k499!==499) throw Error("order");
console.log("ok");
"#).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .arg(&path)
        .output()
        .unwrap();
    std::fs::remove_file(path).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "ok");
}
