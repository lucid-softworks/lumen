use std::{fs, process::Command};

#[test]
fn cp_preserve_timestamps() {
    let root = std::env::temp_dir().join(format!(
        "lumen-cp_preserve_timestamps-{}",
        std::process::id()
    ));
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("main.mjs"),
        r#"
        import fs from "node:fs";
        fs.mkdirSync("src");
        fs.writeFileSync("src/file","1");
        const options = {preserveTimestamps:true};
        for (const [path, copy] of [
            ["single", () => fs.cpSync("src/file","single",options)],
            ["tree/file", () => fs.cpSync("src","tree",{...options,recursive:true})],
            ["copy", () => fs.promises.cp("src/file","copy",options)],
        ]) {
            for (const [atime, mtime] of [
                [1000000000, 1000000010],
                [1700000000.123456, 1600000000.654321],
                // A number cannot name a time before 1970.
                [new Date(-5500), new Date(-86400250)],
                ["-0.5", "1600000000.5"],
            ]) {
                fs.utimesSync("src/file", atime, mtime);
                const expected = fs.statSync("src/file");
                await copy();
                const result = fs.statSync(path);
                for (const time of ["atimeMs", "mtimeMs"]) {
                    // A double cannot hold every step of the clock.
                    if (Math.abs(result[time] - expected[time]) > 0.001)
                        throw Error(`${path} ${time}: ${result[time]}, expected ${expected[time]}`);
                }
            }
            fs.utimesSync("src/file", new Date(-5500), new Date(-5500));
            await copy();
            if (fs.statSync(path).mtimeMs !== -5500) throw Error(`${path} ${fs.statSync(path).mtimeMs}`);
        }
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
