use lumen_runtime::{Runtime, Value};

// Expected values come from Node.js 26.15.1.
#[test]
fn dirent_exposes_name_and_parent_path_without_the_legacy_path() {
    let root = std::env::temp_dir().join(format!("lumen-dirent-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(root.join("folder")).unwrap();
    std::fs::write(root.join("file"), []).unwrap();

    let source = r#"
import fs from "node:fs";
import constants from "node:constants";
import assert from "node:assert/strict";

const root = FIXTURE_DIR;
const options = { withFileTypes: true };
function check(entry) {
  assert.ok(entry instanceof fs.Dirent);
  assert.equal("path" in entry, false);
  assert.equal("_kind" in entry, false);
  assert.deepEqual(Object.keys(entry), ["name", "parentPath"]);
  assert.equal(entry.parentPath, root);
  const [type] = Object.getOwnPropertySymbols(entry);
  assert.equal(entry[type], entry.name === "file" ? constants.UV_DIRENT_FILE : constants.UV_DIRENT_DIR);
  assert.equal(entry.isFile(), entry.name === "file");
  assert.equal(entry.isDirectory(), entry.name === "folder");
  assert.equal(entry.isSymbolicLink(), false);
}

check(new fs.Dirent("file", constants.UV_DIRENT_FILE, root));
fs.readdirSync(root, options).forEach(check);
(await fs.promises.readdir(root, options)).forEach(check);
const dir = fs.opendirSync(root);
try {
  assert.equal(dir.path, root);
  check(dir.readSync());
  check(dir.readSync());
} finally {
  dir.closeSync();
}
export default true;
"#
    .replace("FIXTURE_DIR", &format!("{:?}", root.to_string_lossy()));

    let mut runtime = Runtime::new();
    let result = runtime.eval_module(&source, "fs-dirent.mjs");
    std::fs::remove_dir_all(&root).unwrap();
    let mut module = result.expect("fs.Dirent shape and type checks");
    assert!(matches!(module.get("default").unwrap(), Value::Bool(true)));
}
