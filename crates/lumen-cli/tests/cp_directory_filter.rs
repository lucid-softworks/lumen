use std::{fs, process::Command};

#[test]
fn cp_directory_filter() {
    let root =
        std::env::temp_dir().join(format!("lumen-cp_directory_filter-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("main.mjs"), r#"
    import fs from "node:fs";
    fs.mkdirSync("src/nested", {recursive:true});
    fs.writeFileSync("src/nested/file", "data");
    for (const copy of [
      o => fs.cpSync(Buffer.from("src"), Buffer.from("dest"), o),
      o => fs.promises.cp("src", "dest", o),
      o => new Promise((res, rej) => fs.cp("src", "dest", o, e => e ? rej(e) : res()))
    ]) {
      const seen = [];
      await copy({recursive:true, filter(src, dest) { seen.push(src, dest); return false; }});
      if (seen.join() !== "src,dest" || fs.existsSync("dest")) throw Error("root filter");
    }
    await fs.promises.cp("src", "dest", {recursive:true, async filter(src) { return src === "src"; }});
    if (!fs.existsSync("dest") || fs.existsSync("dest/nested")) throw Error("nested filter");
    "#).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.mjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
}
