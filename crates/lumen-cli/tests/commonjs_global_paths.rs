use std::{fs, process::Command};

#[test]
fn node_path_resolves_after_local_packages_and_respects_exports() {
    let dir = std::env::temp_dir().join(format!("lumen-node-path-{}", std::process::id()));
    let app = dir.join("app");
    let first = dir.join("global-first");
    let second = dir.join("global-second");
    for (path, contents) in [
        (
            "global-first/@fixture/colors/package.json",
            r#"{"exports":{".":{"require":"./red.cjs"},"./blue":"./blue.cjs","./shades/*":"./*.cjs","./unavailable":{"require":null,"default":"./red.cjs"}}}"#,
        ),
        (
            "global-first/@fixture/colors/red.cjs",
            "module.exports = 'red'",
        ),
        (
            "global-first/@fixture/colors/blue.cjs",
            "module.exports = 'blue'",
        ),
        (
            "global-first/@fixture/colors/internal.cjs",
            "module.exports = 'internal'",
        ),
        (
            "global-second/spare/index.js",
            "module.exports = 'second path'",
        ),
        ("global-first/twin/index.js", "module.exports = 'global'"),
        ("app/node_modules/twin/index.js", "module.exports = 'local'"),
        (
            "app/check.cjs",
            r#"
            console.log(require('@fixture/colors'), require('@fixture/colors/blue'));
            console.log(require('@fixture/colors/shades/blue'));
            console.log(require.resolve('@fixture/colors/blue') === require.resolve('@fixture/colors/shades/blue'));
            for (const key of ['@fixture/colors/internal.cjs', '@fixture/colors/unavailable']) {
                try { require(key); } catch (err) { console.log(err.code); }
            }
            console.log(require('spare'), require('twin'));
        "#,
        ),
    ] {
        let file = dir.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, contents).unwrap();
    }

    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .env("NODE_PATH", std::env::join_paths([first, second]).unwrap())
        .current_dir(&app)
        .arg("check.cjs")
        .output()
        .unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "red blue",
            "blue",
            "true",
            "ERR_PACKAGE_PATH_NOT_EXPORTED",
            "ERR_PACKAGE_PATH_NOT_EXPORTED",
            "second path local"
        ]
    );
}
