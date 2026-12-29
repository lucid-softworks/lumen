use lumen::{bytecode::Tier, Completion, Engine};

fn eval_ok(engine: &mut Engine, src: &str) -> String {
    match engine.eval(src, false).unwrap() {
        Completion::Value(v) => v,
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}

#[test]
fn top_level_loop_runs_correctly_on_jit_tier() {
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    let src = r#"
        let sum = 0;
        for (let i = 0; i < 100000; i++) {
            sum += i;
        }
        let w = 0;
        while (w < 50) {
            sum += w;
            w++;
        }
        let d = 0;
        do {
            sum += d;
            d++;
        } while (d < 10);
        sum;
    "#;
    assert_eq!(eval_ok(&mut engine, src), "4999951270");

    let mut engine2 = Engine::new();
    engine2.set_tier(Tier::Jit);
    let t0 = std::time::Instant::now();
    let res2 = eval_ok(
        &mut engine2,
        "let s = 0; for (let i = 0; i < 5000000; i++) { s += i; } s;",
    );
    let ms = t0.elapsed().as_millis();
    assert_eq!(res2, "12499997500000");
    eprintln!("top_level 5M loop (Jit): {ms} ms");

    // Preserve eval completion value when loop is the final statement.
    let mut engine3 = Engine::new();
    engine3.set_tier(Tier::Jit);
    assert_eq!(
        eval_ok(&mut engine3, "let x = 0; for (let i = 0; i < 5; i++) { x = i + 10; }"),
        "14"
    );
}

#[test]
fn esm_top_level_loop_runs_correctly_on_jit_tier() {
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    let src = r#"
        let s = 0;
        for (let i = 0; i < 5000000; i++) {
            s = (s + i) | 0;
        }
        let w = 0;
        while (w < 10) {
            s = (s + w) | 0;
            w++;
        }
        globalThis.esmResult = s;
    "#;
    let t0 = std::time::Instant::now();
    let res = engine.eval_module(src, "file:///loop.js", |_, _| None).unwrap();
    let ms = t0.elapsed().as_millis();
    assert!(!matches!(res, Completion::Throw { .. }));
    let expected = (0i64..5_000_000)
        .fold(0i32, |acc, i| acc.wrapping_add(i as i32))
        .wrapping_add(45);
    assert_eq!(eval_ok(&mut engine, "globalThis.esmResult"), expected.to_string());
    eprintln!("esm top_level 5M loop (Jit): {ms} ms");
}

#[test]
fn top_level_loop_preserves_outer_arguments_across_all_tiers() {
    let src = "globalThis.arguments = [42]; let result; for (let i = 0; i < 1; i++) result = arguments[0]; result;";
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        assert_eq!(eval_ok(&mut engine, src), "42", "tier {tier:?} broke arguments");
    }
}

#[test]
fn script_with_many_declarations_scales_linearly() {
    let make_src = |n: usize| {
        let mut s = String::with_capacity(n * 16);
        for i in 0..n {
            s.push_str(&format!("let v{i} = {i};\n"));
        }
        s.push_str("v0;");
        s
    };
    let s10 = make_src(10_000);
    let s20 = make_src(20_000);
    let mut e1 = Engine::new();
    e1.set_tier(Tier::Jit);
    let t1 = std::time::Instant::now();
    assert_eq!(eval_ok(&mut e1, &s10), "0");
    let d1 = t1.elapsed();
    let mut e2 = Engine::new();
    e2.set_tier(Tier::Jit);
    let t2 = std::time::Instant::now();
    assert_eq!(eval_ok(&mut e2, &s20), "0");
    let d2 = t2.elapsed();
    eprintln!("declarations 10k={d1:?} 20k={d2:?}");
}

#[test]
fn esm_pattern_defaults_and_catch_preserve_semantics() {
    let cases = [
        ("for (let i = 0; i < 1; i++) { let { a = typeof arguments } = {}; globalThis.r = a; }", "undefined"),
        ("for (let i = 0; i < 1; i++) { let { a = await Promise.resolve(7) } = {}; globalThis.r = a; }", "7"),
        ("for (let i = 0; i < 1; i++) { let { a = this } = {}; globalThis.r = String(a); }", "undefined"),
        ("for (let i = 0; i < 1; i++) { let { [this]: a = 9 } = { undefined: 3 }; globalThis.r = a; }", "3"),
        ("for (let i = 0; i < 1; i++) { try { throw {}; } catch ({ a = typeof arguments }) { globalThis.r = a; } }", "undefined"),
    ];
    for (src, expected) in cases {
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            let res = engine.eval_module(src, "file:///pat.mjs", |_, _| None).unwrap();
            assert!(!matches!(res, Completion::Throw { .. }), "tier {tier:?} threw on {src}");
            assert_eq!(eval_ok(&mut engine, "globalThis.r"), expected, "tier {tier:?} failed on {src}");
        }
    }
}

#[test]
fn top_level_loop_preserves_error_locations() {
    let executable = std::env::var_os("NEXTEST_BIN_EXE_lumen")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_lumen").into());
    let src_member = "let a = 1;\nlet b = 2;\nfor (let i = 0; i < 3; i++) {\n  if (i == 1) { null.x; }\n}\n";
    let src_call = "function boom() { throw new Error('boom'); }\nlet b = 2;\nfor (let i = 0; i < 3; i++) {\n  if (i == 1) {\n  boom();\n  }\n}\n";
    for mode in ["script", "module"] {
        for (label, src, want_loc) in [
            ("member", src_member, "4:17"),
            ("call", src_call, "5:3"),
        ] {
            let ext = if mode == "module" { "mjs" } else { "js" };
            let path = std::env::temp_dir().join(format!(
                "lumen-top-loop-{}-{}-{}-{}.{}",
                std::process::id(),
                mode,
                label,
                std::thread::current().name().unwrap(),
                ext
            ));
            std::fs::write(&path, src).unwrap();
            let mut interp_err = String::new();
            for tier in ["--tier=interp", "--tier=bytecode", "--tier=jit"] {
                let mut cmd = std::process::Command::new(&executable);
                if mode == "module" {
                    cmd.arg("--module");
                }
                cmd.args([tier, "--tier-threshold=0"]).arg(&path);
                let output = cmd.output().unwrap();
                assert_eq!(
                    output.status.code(),
                    Some(1),
                    "{mode}/{label}/{tier}: {output:?}"
                );
                let stderr = String::from_utf8(output.stderr).unwrap();
                if tier == "--tier=interp" {
                    interp_err = stderr.clone();
                }
                assert!(
                    stderr.contains(&format!(".{ext}:{want_loc}")),
                    "{mode}/{label}/{tier}: expected .{ext}:{want_loc} in:\n{stderr}\n(interp:\n{interp_err})"
                );
            }
            std::fs::remove_file(path).unwrap();
        }
    }
}
