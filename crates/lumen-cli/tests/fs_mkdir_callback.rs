use std::{fs, process::Command};

#[test]
fn mkdir_validates_before_scheduling_but_delivers_io_errors_to_the_callback() {
    let root = std::env::temp_dir().join(format!("lumen-mkdir-callback-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .args([
            "-e",
            r#"
            const fs = require("node:fs");
            let unexpectedCallbacks = 0;
            function invalid(options) {
                try {
                    fs.mkdir("bad", options, () => { unexpectedCallbacks++; });
                    return "no throw";
                } catch (e) { return e.code; }
            }
            console.log(invalid({ mode: "9z" }), invalid("78"), invalid({ mode: -1 }));
            const options = { recursive: true, mode: "700" };
            let returned = false;
            fs.mkdir("parent/child", options, (err) => {
                console.log(returned, err?.code || "ok", fs.existsSync("parent/child"), unexpectedCallbacks);
                let returnedAgain = false;
                fs.mkdir("parent", (err) => console.log(returnedAgain, err?.code));
                returnedAgain = true;
            });
            returned = true;
            options.mode = "9z";
            options.recursive = false;
            "#,
        ])
        .output()
        .unwrap();
    let bad_created = root.join("bad").exists();
    fs::remove_dir_all(root).unwrap();
    assert!(!bad_created, "invalid mode created a directory");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .collect::<Vec<_>>(),
        [
            "ERR_INVALID_ARG_VALUE ERR_INVALID_ARG_VALUE ERR_OUT_OF_RANGE",
            "true ok true 0",
            "true EEXIST",
        ]
    );
}
