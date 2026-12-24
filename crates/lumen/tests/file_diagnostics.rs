use std::{fs, process::Command};

fn run(source: &str, flags: &[&str]) -> std::process::Output {
    let path = std::env::temp_dir().join(format!(
        "lumen-{}-{}.js",
        std::process::id(),
        std::thread::current().name().unwrap()
    ));
    fs::write(&path, source).unwrap();
    // Nextest unpacks the Intel macOS test archive on a different runner.
    let executable = std::env::var_os("NEXTEST_BIN_EXE_lumen")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_lumen").into());
    let output = Command::new(executable)
        .args(flags)
        .arg(&path)
        .output()
        .unwrap();
    fs::remove_file(path).unwrap();
    output
}

fn failure(source: &str, flags: &[&str]) -> String {
    let output = run(source, flags);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stdout.is_empty());
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn script_syntax_errors_point_to_the_offending_token() {
    for (source, message, excerpt) in [
        (
            "function add(a, b) {\n  return (a + b;\n}\n",
            "expected ')' before ';'",
            ".js:2:16\n  return (a + b;\n               ^",
        ),
        (
            "const x = 42\nconst y = ;\n",
            "unexpected token ';'",
            ".js:2:11\nconst y = ;\n          ^",
        ),
        (
            "// test\r\n\tconst π = ;",
            "unexpected token ';'",
            ".js:2:12\n\tconst π = ;\n\t          ^",
        ),
    ] {
        let text = failure(source, &[]);
        assert!(text.contains(message) && text.contains(excerpt), "{text}");
    }
}

#[test]
fn module_hint_is_specific_to_top_level_await_operands() {
    let text = failure("const x = 1;\nconst y = await import('./x.mjs');", &[]);
    assert!(
        text.contains("top-level await requires module mode"),
        "{text}"
    );
    assert!(text.contains(".js:2:11\nconst y = await import('./x.mjs');\n          ^^^^^\nhelp: run with --module"), "{text}");
    let source = "const y = await Promise.resolve(42);";
    assert!(failure(source, &[]).contains("--module"));
    assert!(run(source, &["--module"]).status.success());
    assert!(run("let await = 42; const y = await;", &[])
        .status
        .success());
    for code in [
        "function f() { return await foo(); }",
        "obj.await foo()",
        "const y = await;",
    ] {
        assert!(!failure(code, &[]).contains("--module"));
    }
}

#[test]
fn stack_frames_follow_the_throw_across_execution_tiers() {
    for tier in ["--tier=interp", "--tier=bytecode", "--tier=jit"] {
        let text = failure(
            "function greet() {\n  return mesage;\n}\ngreet();\n",
            &[tier, "--tier-threshold=0"],
        );
        assert!(
            text.contains("ReferenceError: mesage is not defined"),
            "{text}"
        );
        assert!(
            text.contains(".js:2:3\n  return mesage;\n  ^"),
            "{tier}: {text}"
        );
        assert!(
            text.contains("at greet (")
                && text.contains(".js:2:3)\n    at ")
                && text.contains(".js:4:1)"),
            "{tier}: {text}"
        );
    }
}

#[test]
fn nested_block_uses_the_innermost_statement_once() {
    for tier in ["--tier=interp", "--tier=bytecode", "--tier=jit"] {
        let text = failure("function f() {\n  if (true) {\n    const x = 1;\n    return missing + x;\n  }\n}\nf();", &[tier, "--tier-threshold=0"]);
        assert!(
            text.contains(".js:4:5\n    return missing + x;\n    ^"),
            "{tier}: {text}"
        );
        assert_eq!(text.matches("at f (").count(), 1, "{tier}: {text}");
    }
}

#[test]
fn template_substitutions_use_file_offsets() {
    let text = failure("const x = `start\n${1 + ;}`;", &[]);
    assert!(text.contains(".js:2:7\n${1 + ;}`;\n      ^"), "{text}");
}

#[test]
fn continuation_and_primitive_locations_across_tiers() {
    for tier in ["--tier=interp", "--tier=bytecode", "--tier=jit"] {
        let flags = [tier, "--tier-threshold=0"];
        for (expression, expected) in [
            ("(\n    mesage\n  )", ".js:3:5\n    mesage\n    ^"),
            ("1 +\n    absent()", ".js:3:5\n    absent();\n    ^"),
            ("(\n    null.x\n  )", ".js:3:5\n    null.x\n    ^"),
            ("null\n    .x", ".js:3:5\n    .x;\n    ^"),
            ("`name\n  ${mesage}`", ".js:3:5\n  ${mesage}`;\n    ^"),
            (
                "(\n    true &&\n      missing\n  )",
                ".js:4:7\n      missing\n      ^",
            ),
        ] {
            let text = failure(
                &format!("function greet() {{\n  return {expression};\n}}\ngreet();"),
                &flags,
            );
            assert!(
                text.contains(expected) && text.contains("at greet ("),
                "{tier}: {text}"
            );
        }
        for value in [
            "'boom'",
            "42",
            "null",
            "undefined",
            "false",
            "1n",
            "Symbol('hi')",
        ] {
            let text = failure(
                &format!("function fail() {{\n  throw {value};\n}}\nfail();"),
                &flags,
            );
            assert!(
                text.contains(&format!(".js:2:3\n  throw {value};\n  ^")),
                "{tier}: {text}"
            );
            assert!(
                text.contains("at fail (") && text.contains(".js:4:1)"),
                "{tier}: {text}"
            );
        }
    }
}

#[test]
fn semantic_errors_name_the_source_token() {
    for (source, expected) in [
        (
            "const x = 1;\nexport {missing};\n",
            ".js:2:9\nexport {missing};\n        ^",
        ),
        (
            "const x = 1;\nexport {x,\n  unknown as other};",
            ".js:3:3\n  unknown as other};\n  ^",
        ),
        (
            "export const x = 1;\nexport {x};",
            ".js:2:9\nexport {x};\n        ^",
        ),
        ("let x;\nlet x = 1;", ".js:2:5\nlet x = 1;\n    ^"),
        ("let x;\nx.#missing;", ".js:2:3\nx.#missing;\n  ^"),
    ] {
        let text = failure(source, &["--module"]);
        assert!(text.contains(expected), "{text}");
    }
}
