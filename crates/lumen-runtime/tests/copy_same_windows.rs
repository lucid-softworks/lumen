#![cfg(windows)]

#[test]
fn copy_same_windows() {
    let dir = std::env::temp_dir().join(format!("lumen-same_windows-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let source = r#"
        import fs from "node:fs";
        const root = "BASE", src = root + "/file", dst = root + "/copy";
        const excl = fs.constants.COPYFILE_EXCL;
        fs.writeFileSync(src,"data");
        fs.copyFileSync(src,src);
        fs.linkSync(src,dst);
        await fs.promises.copyFile(src,dst);
        if (fs.readFileSync(src,"utf8") !== "data") throw Error("source changed");
        const other = root + "/other";
        fs.writeFileSync(other,"other");
        fs.copyFileSync(src,other);
        if (fs.readFileSync(other,"utf8") !== "data") throw Error("different files");
    "#
    .replace("BASE", &dir.to_string_lossy().replace('\\', "/"));
    let mut runtime = lumen_runtime::Runtime::new();
    let result = runtime.eval_module(&source, "copy_same_windows.mjs");
    std::fs::remove_dir_all(dir).unwrap();
    result.unwrap();
}
