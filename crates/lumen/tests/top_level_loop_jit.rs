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
