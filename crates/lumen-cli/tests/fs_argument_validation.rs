use std::{fs, process::Command};

#[test]
fn fs_rejects_a_missing_callback_and_an_invalid_path() {
    let root = std::env::temp_dir().join(format!("lumen-fs-arguments-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .args([
            "-e",
            r#"
            const fs = require("node:fs");
            const code = (f) => { try { f(); return "ok"; } catch (e) { return e.code; } };
            fs.writeFileSync("a", "data");
            const fd = fs.openSync("a", "r+");
            console.log([
                () => fs.copyFile("a", "b"),
                () => fs.unlink("missing"),
                () => fs.readFile("a"),
                () => fs.open("a"),
                () => fs.exists("a"),
                () => fs.read(fd, Buffer.alloc(1), 0, 1, 0),
                () => fs.write(fd, "x"),
                () => fs.readv(fd, [Buffer.alloc(1)]),
                () => fs.writev(fd, [Buffer.from("x")]),
                () => fs.cp("a", "b"),
                () => fs.glob("*"),
                () => fs.opendir("."),
                () => fs.lchmod("a", 0o644),
            ].map(code).join(" "));
            console.log([
                () => fs.copyFileSync("a", undefined),
                () => fs.copyFileSync(1, "b"),
                () => fs.statSync(null),
                () => fs.writeFileSync({}, "x"),
                () => fs.copyFileSync("a", "b\0c"),
                () => fs.openSync(Buffer.from("b\0c"), "w"),
                () => fs.statSync(new URL("file:///b%00c")),
            ].map(code).join(" "));
            console.log(fs.existsSync(undefined), code(() => fs.close(fd)));
            console.log(fs.readFileSync(Buffer.from("a"), "utf8"), fs.readdirSync(".").join(","));
            fs.promises.stat(42).catch((e) => console.log(e.code));
            "#,
        ])
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    let missing = ["ERR_INVALID_ARG_TYPE"; 13].join(" ");
    let invalid = [
        ["ERR_INVALID_ARG_TYPE"; 4].join(" "),
        ["ERR_INVALID_ARG_VALUE"; 3].join(" "),
    ]
    .join(" ");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .collect::<Vec<_>>(),
        [
            missing.as_str(),
            invalid.as_str(),
            "false ok",
            "data a",
            "ERR_INVALID_ARG_TYPE",
        ]
    );
}

#[test]
fn fs_read_file_validates_the_path_before_returning() {
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
            const fs = require("node:fs");
            const code = (f) => { try { f(); return "ok"; } catch (e) { return e.code; } };
            const cb = () => console.log("unexpected callback");
            console.log([
                () => fs.readFile("a\0b", cb),
                () => fs.readFile("a\0b", null, cb),
                () => fs.readFile("a\0b", undefined, cb),
                () => fs.readFile("a\0b", "utf8", cb),
                () => fs.readFile("file:///a%00b", cb),
                () => fs.readFile(null, cb),
            ].map(code).join(" "));
            const missing = (error) => console.log(error.code);
            console.log([
                () => fs.readFile("lumen-missing-file", missing),
                () => fs.readFile("lumen-missing-file", null, missing),
            ].map(code).join(" "));
            "#,
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let invalid = [
        ["ERR_INVALID_ARG_VALUE"; 5].join(" "),
        "ERR_INVALID_ARG_TYPE".into(),
    ]
    .join(" ");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .collect::<Vec<_>>(),
        [invalid.as_str(), "ok ok", "ENOENT", "ENOENT"]
    );
}
