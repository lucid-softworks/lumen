use std::{fs, process::Command};

#[test]
fn require_observes_load_and_compile_overrides() {
    let root = std::env::temp_dir().join(format!("lumen-hooks-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("fixture.cjs"), "module.exports='original'").unwrap();
    fs::write(
        root.join("entry.cjs"),
        r#"
const Module = require("node:module");
const load = Module._load, compile = Module.prototype._compile;
let loads = 0, compiles = 0;
Module._load = function(id, parent, main) {
  if (id !== "./fixture.cjs" || parent !== module || main) throw Error("load args");
  loads++;
  return load.apply(this, arguments);
};
Module.prototype._compile = function(source, file) {
  if (!(this instanceof Module) || this.filename !== file) throw Error("compile receiver");
  compiles++;
  return compile.call(this, source.replace("original", "changed"), file);
};
console.log(require("./fixture.cjs"), require("./fixture.cjs"), loads, compiles);
"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("entry.cjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        "changed changed 2 1"
    );
}
