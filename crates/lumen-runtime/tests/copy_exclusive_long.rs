#![cfg(windows)]

#[test]
fn copy_exclusive_long() {
    let dir = std::env::temp_dir().join(format!("lumen-exclusive_long-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let source = r#"
        import fs from "node:fs";
        const root = "BASE", src = root + "/file", dst = root + "/copy";
        const excl = fs.constants.COPYFILE_EXCL;
        fs.writeFileSync(src,"data");
        const deep = root + "/" + "a".repeat(150) + "/" + "b".repeat(150);
        fs.mkdirSync(deep,{recursive:true});
        const path = deep + "/copy";
        fs.copyFileSync(src,path,excl);
        await fs.promises.copyFile(path,dst,excl);
        if (fs.readFileSync(dst,"utf8") !== "data") throw Error("missing data");
        fs.writeFileSync(src,"changed");
        let code;
        try { fs.copyFileSync(src,path,excl); } catch(e) { code = e.code; }
        if (code !== "EEXIST" || fs.readFileSync(path,"utf8") !== "data") throw Error("overwrite");
    "#
    .replace("BASE", &dir.to_string_lossy().replace('\\', "/"));
    let mut runtime = lumen_runtime::Runtime::new();
    let result = runtime.eval_module(&source, "copy_exclusive_long.mjs");
    std::fs::remove_dir_all(dir).unwrap();
    result.unwrap();
}
