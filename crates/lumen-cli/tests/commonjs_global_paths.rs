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

#[test]
fn export_arrays_select_targets_before_checking_files() {
    let dir = std::env::temp_dir().join(format!("lumen-export-arrays-{}", std::process::id()));
    let app = dir.join("app");
    let global = dir.join("global");
    for (prefix, root) in [
        ("local", app.join("node_modules")),
        ("global", global.clone()),
    ] {
        for (name, exports) in [
            ("fallback", r#"["invalid","./good.cjs"]"#),
            ("missing", r#"["./absent.cjs","./good.cjs"]"#),
            ("invalid", r#"["invalid"]"#),
            (
                "encoded-fallback",
                r#"["./sub/%2E/entry.cjs","./good.cjs"]"#,
            ),
            ("encoded-invalid", r#"["./sub/%2e/entry.cjs"]"#),
            (
                "encoded-name-missing",
                r#"["./name%2efile.cjs","./good.cjs"]"#,
            ),
            ("null-first", r#"[null,"./good.cjs"]"#),
            ("null-last", r#"["invalid",null]"#),
        ] {
            let package = root.join(format!("{prefix}-{name}"));
            fs::create_dir_all(&package).unwrap();
            fs::write(
                package.join("package.json"),
                format!(r#"{{"exports":{exports}}}"#),
            )
            .unwrap();
            fs::write(package.join("good.cjs"), "module.exports = 42").unwrap();
        }
    }
    fs::write(
        app.join("check.cjs"),
        r#"
        for (const prefix of ['local', 'global']) {
            for (const name of ['fallback', 'missing', 'invalid', 'encoded-fallback',
                                'encoded-invalid', 'encoded-name-missing', 'null-first', 'null-last']) {
                try { console.log(require(prefix + '-' + name)); }
                catch (error) { console.log(error.code); }
            }
        }
        "#,
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .env("NODE_PATH", &global)
        .current_dir(&app)
        .arg("check.cjs")
        .output()
        .unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert!(output.status.success(), "{output:?}");
    let expected = [
        "42",
        "MODULE_NOT_FOUND",
        "ERR_INVALID_PACKAGE_TARGET",
        "42",
        "ERR_INVALID_PACKAGE_TARGET",
        "MODULE_NOT_FOUND",
        "42",
        "ERR_PACKAGE_PATH_NOT_EXPORTED",
    ];
    assert_eq!(
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        expected.repeat(2)
    );
}

#[test]
fn package_export_urls_resolve_filenames_at_either_root() {
    let dir =
        std::env::temp_dir().join(format!("lumen export filenames # % {}", std::process::id()));
    let app = dir.join("app");
    let global = dir.join("global");
    for (prefix, root) in [
        ("local", app.join("node_modules")),
        ("global", global.clone()),
    ] {
        for (name, target, file) in [
            ("dot", "./name%2efile.cjs", Some(("name.file.cjs", 41))),
            ("space", "./space%20file.cjs", Some(("space file.cjs", 43))),
            (
                "percent",
                "./literal%25name.cjs",
                Some(("literal%name.cjs", 44)),
            ),
            ("missing", "./absent%20file.cjs", None),
            ("query", "./query.cjs?x=1", Some(("query.cjs", 45))),
            ("fragment", "./fragment.cjs#x", Some(("fragment.cjs", 46))),
            ("missing-query", "./missing-query.cjs?x=1", None),
            ("missing-fragment", "./missing-fragment.cjs#x", None),
        ] {
            let package = root.join(format!("{prefix}-{name}"));
            fs::create_dir_all(&package).unwrap();
            fs::write(
                package.join("package.json"),
                format!(r#"{{"exports":["{target}","./good.cjs"]}}"#),
            )
            .unwrap();
            fs::write(package.join("good.cjs"), "module.exports = 42").unwrap();
            if let Some((filename, value)) = file {
                fs::write(package.join(filename), format!("module.exports = {value}")).unwrap();
            }
        }
    }
    fs::write(
        app.join("check.cjs"),
        r#"
        for (const prefix of ['local', 'global']) {
            for (const name of ['dot', 'space', 'percent', 'missing',
                                'query', 'fragment', 'missing-query', 'missing-fragment']) {
                try { console.log(require(prefix + '-' + name)); }
                catch (err) { console.log(err.code); }
            }
        }
        "#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .env("NODE_PATH", global)
        .current_dir(&app)
        .arg("check.cjs")
        .output()
        .unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert!(output.status.success(), "{output:?}");
    let expected = [
        "41",
        "43",
        "44",
        "MODULE_NOT_FOUND",
        "45",
        "46",
        "MODULE_NOT_FOUND",
        "MODULE_NOT_FOUND",
    ];
    assert_eq!(
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        expected.repeat(2)
    );
}
