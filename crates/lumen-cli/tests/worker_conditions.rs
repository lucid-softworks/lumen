use std::{fs, process::Command};

#[test]
fn worker_conditions() {
    let root = std::env::temp_dir().join(format!("lumen-worker_conditions-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("main.cjs"),
        r#"
    const fs = require("node:fs");
    const {Worker} = require("node:worker_threads");
    fs.mkdirSync("node_modules/pkg", {recursive:true});
    fs.writeFileSync("node_modules/pkg/package.json", JSON.stringify({
      exports: {"react-server":"./custom.js", default:"./default.js"}
    }));
    fs.writeFileSync("node_modules/pkg/custom.js", "module.exports=42");
    fs.writeFileSync("node_modules/pkg/default.js", "module.exports=0");
    const execArgv = ["--conditions", "react-server", "--conditions=second"];
    const worker = new Worker(`
      const {parentPort} = require("node:worker_threads");
      const mod = require("node:module");
      const resolved = require.resolve("pkg");
      let conditions;
      mod.registerHooks({ resolve(spec, ctx, next) {
        conditions = ctx.conditions;
        return next(spec, ctx);
      }});
      const value = require("pkg");
      parentPort.postMessage([process.execArgv, conditions, value, resolved]);
    `, {eval:true, execArgv});
    worker.on("message", ([args, conditions, value, resolved]) => {
      if (args.join() !== execArgv.join() || !conditions.includes("react-server") ||
          !conditions.includes("second") || value !== 42 || !resolved.endsWith("custom.js") ||
          require("pkg") !== 0) throw Error("condition mismatch");
      console.log("ok");
    });
    "#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.cjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "ok");
}
