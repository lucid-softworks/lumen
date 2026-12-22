#![cfg(unix)]

use std::{fs, process::Command};

#[test]
fn cp_symlink_existing() {
    let root =
        std::env::temp_dir().join(format!("lumen-cp_symlink_existing-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("main.mjs"),
        r#"
        import fs from "node:fs";
        fs.writeFileSync("a","source");
        fs.writeFileSync("b","destination");
        fs.symlinkSync("a","src");
        fs.cpSync("src","fresh",{force:false});
        if (fs.readlinkSync("fresh") !== "a") throw Error("fresh copy");
        const options = {force:false,errorOnExist:true};
        for (const target of ["b","missing"]) {
            const dest = "link-" + target;
            fs.symlinkSync(target,dest);
            for (const copy of [
                () => fs.cpSync("src",dest,options),
                () => fs.promises.cp("src",dest,options),
                () => new Promise((resolve,reject) =>
                    fs.cp("src",dest,options,e => e ? reject(e) : resolve())),
            ]) {
                let code;
                try { await copy(); } catch (error) { code = error.code; }
                if (code !== "ERR_FS_CP_EEXIST" || fs.readlinkSync(dest) !== target)
                    throw Error("replaced destination " + code);
            }
            fs.cpSync("src",dest,{force:false});
            if (fs.readlinkSync(dest) !== target) throw Error("no overwrite");
            fs.cpSync("src",dest,{force:true});
            if (fs.readlinkSync(dest) !== "a") throw Error("forced overwrite");
        }
        if (fs.readFileSync("b","utf8") !== "destination") throw Error("target changed");
    "#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.mjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
}
