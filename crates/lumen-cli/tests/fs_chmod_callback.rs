use std::{fs, process::Command};

#[test]
fn chmod_validates_modes_before_scheduling_callbacks() {
    let root = std::env::temp_dir().join(format!("lumen-chmod-callback-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let outputs: Vec<_> = ["interp", "bytecode", "jit"]
        .into_iter()
        .map(|tier| {
            let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
                .current_dir(&root)
                .args([
                    &format!("--tier={tier}"),
                    "--tier-threshold=0",
                    "-e",
                    r#"
                    const fs = require("node:fs");
                    fs.writeFileSync("file", "data");
                    const fd = fs.openSync("file", "r+");
                    let unexpected = 0;
                    const methods = {
                        chmod: (mode, cb) => fs.chmod("file", mode, cb),
                        fchmod: (mode, cb) => fs.fchmod(fd, mode, cb),
                        lchmod: (mode, cb) => fs.lchmod("file", mode, cb),
                    };
                    for (const [name, call] of Object.entries(methods)) {
                        for (const [mode, expected] of [
                            ["9z", "ERR_INVALID_ARG_VALUE"], ["", "ERR_INVALID_ARG_VALUE"],
                            [-1, "ERR_OUT_OF_RANGE"], [1.5, "ERR_OUT_OF_RANGE"],
                            [2 ** 32, "ERR_OUT_OF_RANGE"], [true, "ERR_INVALID_ARG_TYPE"],
                            [undefined, "ERR_INVALID_ARG_TYPE"], [null, "ERR_INVALID_ARG_TYPE"],
                        ]) {
                            let code = "returned";
                            try { call(mode, () => { unexpected++; }); }
                            catch (error) { code = error.code; }
                            if (code !== expected) throw Error(name + ": " + code + " != " + expected);
                        }
                    }
                    let returned = false;
                    fs.chmod("file", "600", (error) => {
                        if (!returned || error) throw Error("chmod callback: " + error);
                        let fdReturned = false;
                        fs.fchmod(fd, "640", (error) => {
                            if (!fdReturned || error) throw Error("fchmod callback: " + error);
                            if (process.platform !== "win32" && (fs.statSync("file").mode & 0o777) !== 0o640)
                                throw Error("wrong mode");
                            let missingReturned = false;
                            fs.chmod("missing", "600", (error) => {
                                if (!missingReturned || error?.code !== "ENOENT" || unexpected !== 0)
                                    throw Error("missing callback: " + error + ", unexpected: " + unexpected);
                                fs.closeSync(fd);
                                console.log("ok");
                            });
                            missingReturned = true;
                        });
                        fdReturned = true;
                    });
                    returned = true;
                    "#,
                ])
                .output()
                .unwrap();
            (tier, output)
        })
        .collect();
    fs::remove_dir_all(root).unwrap();
    for (tier, output) in outputs {
        assert!(output.status.success(), "{tier}: {output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "ok",
            "{tier}"
        );
    }
}
