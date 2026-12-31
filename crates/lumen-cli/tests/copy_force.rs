use std::{fs, process::Command};

#[test]
fn recursive_copies_honor_forced_clone_mode() {
    let root = std::env::temp_dir().join(format!("lumen-clone-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .args(["-e", r#"
            const fs = require("node:fs");
            fs.mkdirSync("src");
            fs.writeFileSync("src/test", "ok");
            const mode = fs.constants.COPYFILE_FICLONE_FORCE;
            function outcome(copy, file) {
                try { copy(); } catch (e) {
                    if (e.code !== "ENOTSUP" || fs.existsSync(file)) throw e;
                    return e.code;
                }
                if (fs.readFileSync(file, "utf8") !== "ok") throw Error("contents");
                return "ok";
            }
            const direct = outcome(() => fs.copyFileSync("src/test","file",mode), "file");
            for (const dir of ["plain","filtered"]) {
                const filter = dir === "filtered" ? () => true : undefined;
                const result = outcome(() => fs.cpSync("src",dir,{recursive:true,mode,filter}), dir+"/test");
                if (result !== direct) throw Error("mode lost");
            }
            fs.copyFileSync("src/test", "ordinary");
            if (direct === "ok") {
                try { fs.copyFileSync("src/test", "ordinary", mode | fs.constants.COPYFILE_EXCL); }
                catch (e) { if (e.code === "EEXIST") console.log("passed"); }
            } else console.log("passed");
        "#])
        .output().unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "passed");
}
