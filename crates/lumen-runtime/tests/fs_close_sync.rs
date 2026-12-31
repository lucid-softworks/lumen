use lumen_runtime::{Completion, Runtime};

#[test]
fn sync_fs_methods_surface_an_error_from_the_native_close() {
    let path = std::env::temp_dir().join(format!("lumen-fs-close-{}.txt", std::process::id()));
    let source = r#"
      const { strict: assert } = require("node:assert");
      const fs = require("node:fs");
      const path = FIXTURE_PATH;
      const close = __fs_native.closeSync;
      const failure = Object.assign(new Error("simulated close failure"), { code: "EIO" });
      let closes = 0;
      __fs_native.closeSync = fd => { close(fd); closes++; throw failure; };
      try {
        for (const operation of [
          () => fs.closeSync(fs.openSync(path, "w")),
          () => fs.writeFileSync(path, "a"),
          () => fs.appendFileSync(path, "b"),
        ]) {
          let error;
          try { operation(); } catch (err) { error = err; }
          assert.strictEqual(error, failure);
        }
        assert.strictEqual(closes, 3);
      } finally { __fs_native.closeSync = close; }
      const fd = fs.openSync(path, "r");
      fs.closeSync(fd);
      let invalid;
      try { fs.closeSync(fd); } catch (err) { invalid = err.code; }
      assert.strictEqual(invalid, "EBADF");
      "ok";
    "#
    .replace("FIXTURE_PATH", &format!("{:?}", path.to_string_lossy()));
    let result = Runtime::new().eval(&source);
    let _ = std::fs::remove_file(path);
    assert!(matches!(result, Ok(Completion::Value(ref value)) if value == "ok"));
}
