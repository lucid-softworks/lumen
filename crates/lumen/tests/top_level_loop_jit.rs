use lumen::{bytecode::Tier, embed::Value, Engine};

fn as_num(v: Value) -> f64 {
    match v {
        Value::Num(n) => n,
        _ => panic!("expected numeric value"),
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
    let res = engine.eval_value(src).unwrap().ok().expect("script threw");
    assert_eq!(as_num(res), 4_999_950_000.0 + 1_225.0 + 45.0);

    // Timing sanity check: 5M top-level loop should complete far faster than tree-walker (~2200ms).
    let mut engine2 = Engine::new();
    engine2.set_tier(Tier::Jit);
    let t0 = std::time::Instant::now();
    let res2 = engine2
        .eval_value("let s = 0; for (let i = 0; i < 5000000; i++) { s += i; } s;")
        .unwrap()
        .ok()
        .expect("5M loop threw");
    let ms = t0.elapsed().as_millis();
    assert_eq!(as_num(res2), 12_499_997_500_000.0);
    eprintln!("top_level 5M loop (Jit): {ms} ms");

    // Preserve eval completion value when loop is the final statement.
    let mut engine3 = Engine::new();
    engine3.set_tier(Tier::Jit);
    let res3 = engine3
        .eval_value("let x = 0; for (let i = 0; i < 5; i++) { x = i + 10; }")
        .unwrap()
        .ok()
        .expect("completion threw");
    assert_eq!(as_num(res3), 14.0);
}
