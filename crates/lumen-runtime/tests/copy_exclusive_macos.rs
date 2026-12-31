#![cfg(target_os = "macos")]

#[test]
fn copy_exclusive_macos() {
    let dir = std::env::temp_dir().join(format!("lumen-exclusive_macos-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let attr = "com.lumen.copy-test";
    std::fs::write(dir.join("file"), b"data").unwrap();
    assert!(std::process::Command::new("/usr/bin/xattr")
        .args(["-w", attr, "kept"])
        .arg(dir.join("file"))
        .status()
        .unwrap()
        .success());
    let source = r#"
        import fs from "node:fs";
        const root = "BASE", src = root + "/file", dst = root + "/copy";
        const excl = fs.constants.COPYFILE_EXCL;
        fs.copyFileSync(src,dst,excl);
        fs.writeFileSync(src,"changed");
        let code;
        try { fs.copyFileSync(src,dst,excl); } catch(e) { code = e.code; }
        if (code !== "EEXIST" || fs.readFileSync(dst,"utf8") !== "data") throw Error("overwrite");
        fs.mkdirSync(root+"/dir");
        try { fs.copyFileSync(root+"/dir",root+"/tree",excl); } catch(e) { code = e.code; }
        if (code !== "EISDIR" || fs.existsSync(root+"/tree")) throw Error("directory copied");
    "#
    .replace("BASE", &dir.to_string_lossy().replace('\\', "/"));
    let mut runtime = lumen_runtime::Runtime::new();
    let result = runtime.eval_module(&source, "copy_exclusive_macos.mjs");
    let copied = std::process::Command::new("/usr/bin/xattr")
        .args(["-p", attr])
        .arg(dir.join("copy"))
        .output()
        .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    result.unwrap();
    assert!(copied.status.success());
    assert_eq!(String::from_utf8_lossy(&copied.stdout).trim(), "kept");
}
