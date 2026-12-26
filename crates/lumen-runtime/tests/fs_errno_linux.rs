#![cfg(target_os = "linux")]

#[test]
fn filesystem_errors_preserve_errno() {
    let dir = std::env::temp_dir().join(format!("lumen-errno-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::os::unix::fs::symlink("loop", dir.join("loop")).unwrap();
    std::fs::write(dir.join("file"), b"x").unwrap();
    let source = r#"
        import fs from "node:fs";
        const dir = "BASE";
        function check(e, code, errno) {
            if (e?.code !== code || e.errno !== errno)
                throw Error(code + " got " + e?.code + " " + e?.errno);
        }
        function sync(fn) { try { fn(); } catch (e) { return e; } }
        for (const [file, code, errno] of [["loop","ELOOP",-40], ["x".repeat(300),"ENAMETOOLONG",-36]]) {
            const path = dir + "/" + file;
            check(sync(() => fs.statSync(path)), code, errno);
            check(sync(() => fs.readFileSync(path)), code, errno);
            check(await fs.promises.readFile(path).catch(e => e), code, errno);
        }
        const file = dir + "/file", dest = dir + "/copy";
        const clone = sync(() => fs.copyFileSync(file, dest, fs.constants.COPYFILE_FICLONE_FORCE));
        if (clone) check(clone, "ENOTSUP", -95);
        fs.copyFileSync(file, dest);
        check(sync(() => fs.cpSync(file,dest,{force:false,errorOnExist:true})), "ERR_FS_CP_EEXIST",17);
        // Node checks directory identity and entry type before the recursive option.
        const sourceDir = dir + "/source-dir", absent = dir + "/absent";
        fs.mkdirSync(sourceDir);
        check(sync(() => fs.cpSync(sourceDir,absent)), "ERR_FS_EISDIR", undefined);
        check(await fs.promises.cp(sourceDir,absent).catch(e => e), "ERR_FS_EISDIR",21);
        check(await new Promise(resolve => fs.cp(sourceDir,absent,resolve)), "ERR_FS_EISDIR",21);
        check(sync(() => fs.cpSync(sourceDir,dest)), "ERR_FS_CP_DIR_TO_NON_DIR", undefined);
        check(await fs.promises.cp(sourceDir,dest).catch(e => e), "ERR_FS_CP_DIR_TO_NON_DIR",21);
        check(await new Promise(resolve => fs.cp(sourceDir,dest,resolve)), "ERR_FS_CP_DIR_TO_NON_DIR",21);
        check(sync(() => fs.cpSync(sourceDir,sourceDir + "/child")), "ERR_FS_CP_EINVAL", undefined);
        check(await fs.promises.cp(sourceDir,sourceDir + "/child").catch(e => e), "ERR_FS_CP_EINVAL",22);
    "#.replace("BASE", &dir.to_string_lossy());
    let mut runtime = lumen_runtime::Runtime::new();
    let result = runtime.eval_module(&source, "fs_errno_linux.mjs");
    std::fs::remove_dir_all(dir).unwrap();
    result.unwrap();
}
