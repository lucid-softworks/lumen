use std::{fs, process::Command};

fn failure(name: &str, source: &str, flags: &[&str]) -> String {
    let path = std::env::temp_dir().join(format!("lumen-cli-{}-{name}", std::process::id()));
    fs::write(&path, source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args(flags)
        .arg(&path)
        .output()
        .unwrap();
    fs::remove_file(path).unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty());
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn commonjs_diagnostics_hide_the_wrapper() {
    for (name, source, message, excerpt) in [
        (
            "module.cjs",
            "const x = 1;\nconst y = await import('./x.mjs');",
            "top-level await requires module mode",
            "module.cjs:2:11\nconst y = await import('./x.mjs');\n          ^^^^^",
        ),
        (
            "paren.cjs",
            "function add(a, b) {\n  return (a + b;\n}",
            "expected ')' before ';'",
            "paren.cjs:2:16\n  return (a + b;\n               ^",
        ),
        (
            "value.cjs",
            "const x = 42\nconst y = ;",
            "unexpected token ';'",
            "value.cjs:2:11\nconst y = ;\n          ^",
        ),
        (
            "first.cjs",
            "const a = ;",
            "unexpected token ';'",
            "first.cjs:1:11\nconst a = ;\n          ^",
        ),
        (
            "value.mjs",
            "export const a = ;",
            "unexpected token ';'",
            "value.mjs:1:18\nexport const a = ;\n                 ^",
        ),
    ] {
        let text = failure(name, source, &[]);
        assert!(text.contains(message) && text.contains(excerpt), "{text}");
        assert!(
            !text.contains("--module") && !text.contains("Punct("),
            "{text}"
        );
    }
}

#[test]
fn user_stack_includes_function_and_caller_in_both_file_modes() {
    for name in ["name.cjs", "name.mjs"] {
        for tier in ["--tier=interp", "--tier=bytecode", "--tier=jit"] {
            let text = failure(
                name,
                "function greet() {\n  return mesage;\n}\ngreet();\n",
                &[tier, "--tier-threshold=0"],
            );
            assert!(
                text.contains("Uncaught ReferenceError: mesage is not defined"),
                "{text}"
            );
            assert!(
                text.contains(&format!("{name}:2:3\n  return mesage;\n  ^")),
                "{tier}: {text}"
            );
            assert!(
                text.contains("at greet (")
                    && text.contains(":2:3)\n    at ")
                    && text.contains(":4:1)"),
                "{tier}: {text}"
            );
            assert!(
                !text.contains("runMain") && !text.contains("compileCommonJS"),
                "{text}"
            );
        }
    }
}

#[test]
fn reporting_an_uncaught_error_does_not_run_stack_getters() {
    let text = failure("getter.cjs", "const e = new Error('boom');\nObject.defineProperty(e, 'stack', {get() { console.log('getter'); }});\nthrow e;", &[]);
    assert!(
        text.contains("Uncaught Error: boom") && text.contains("getter.cjs:3:1"),
        "{text}"
    );
}

#[test]
fn imported_module_reports_the_dependency_and_importer() {
    let root = std::env::temp_dir().join(format!("lumen-cli-import-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("main.mjs"), "\nimport './dep.mjs';").unwrap();
    fs::write(
        root.join("dep.mjs"),
        "function fail() {\n  throw new Error('failed');\n}\nfail();",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.mjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert_eq!(output.status.code(), Some(1));
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(
        text.contains("dep.mjs:2:3\n  throw new Error('failed');\n  ^"),
        "{text}"
    );
    assert!(
        text.contains("dep.mjs:4:1)") && text.contains("main.mjs:2:1)"),
        "{text}"
    );
}

#[test]
fn resumed_async_error_keeps_the_function_name() {
    let text = failure(
        "async.cjs",
        "async function greet() {\n  await null;\n  return mesage;\n}\ngreet();",
        &[],
    );
    assert!(
        text.contains("at greet (") && text.contains("async.cjs:3:3)"),
        "{text}"
    );
}

#[test]
fn compile_cache_preserves_file_locations_on_miss_and_hit() {
    let root =
        std::env::temp_dir().join(format!("lumen-cli-cache-locations-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let cache = root.join("cache");
    for extension in ["cjs", "mjs"] {
        for (source, expected) in [
            ("function fail() {\n  if (true) {\n    return (\n      missing\n    );\n  }\n}\nfail();", ":4:7\n      missing\n      ^"),
            ("function fail() {\n  throw 'boom';\n}\nfail();", ":2:3\n  throw 'boom';\n  ^"),
            ("const x = 1;\nconst y = ;", ":2:11\nconst y = ;\n          ^"),
        ] {
            // Reuse the cache for identical source at a different path.
            for stem in ["cold", "warm"] {
                let name = format!("{stem}.{extension}");
                fs::write(root.join(&name), source).unwrap();
                let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli")).current_dir(&root)
                    .env("NODE_COMPILE_CACHE", &cache).env_remove("NODE_DISABLE_COMPILE_CACHE")
                    .arg(&name).output().unwrap();
                let text = String::from_utf8(output.stderr).unwrap();
                assert_eq!(output.status.code(), Some(1), "{text}");
                assert!(text.contains(&format!("{name}{expected}")), "{text}");
                if source.starts_with("function") {
                    assert!(text.contains("at fail (") && text.contains(":1)"), "{text}");
                }
            }
        }
    }
    let entries = fs::read_dir(&cache)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert!(fs::read_dir(entries).unwrap().count() >= 4);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn repeated_primitive_throws_do_not_share_frames() {
    let text = failure("repeat.cjs", "function caught() { throw 'same'; }\ntry { caught(); } catch (e) { if (e !== 'same') process.exit(2); }\nfunction fail() {\n  throw 'same';\n}\nfail();", &[]);
    assert!(
        text.contains("repeat.cjs:4:3")
            && text.contains("at fail (")
            && !text.contains("at caught ("),
        "{text}"
    );
}

#[test]
fn invalid_export_names_the_local_identifier() {
    let text = failure("bad.mjs", "const x = 1;\nexport {missing};", &[]);
    assert!(
        text.contains("bad.mjs:2:9\nexport {missing};\n        ^"),
        "{text}"
    );
}

#[test]
fn async_primitive_keeps_its_own_throw_site_until_reporting() {
    let text = failure(
        "rejection.cjs",
        "async function fail() {\n  await null;\n  throw 'boom';\n}\nfail();\nqueueMicrotask(() => { try { throw 'boom'; } catch {} });",
        &[],
    );
    assert!(
        text.contains("UnhandledPromiseRejection")
            && text.contains("at fail (")
            && text.contains("rejection.cjs:3:3\n  throw 'boom';\n  ^"),
        "{text}"
    );
}
