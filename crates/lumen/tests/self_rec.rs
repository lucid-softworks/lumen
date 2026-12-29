use lumen::{bytecode::Tier, embed::Value, Engine};

fn as_num(v: Value) -> f64 {
    match v {
        Value::Num(n) => n,
        _ => panic!("expected numeric value"),
    }
}

#[test]
fn self_rec_accelerates_numeric_recursion_and_preserves_edge_cases() {
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    let t0 = std::time::Instant::now();
    let res = engine
        .eval_value("function fib(n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); } fib(30);")
        .unwrap()
        .ok()
        .expect("fib threw");
    let ms = t0.elapsed().as_millis();
    assert_eq!(as_num(res), 832_040.0);
    eprintln!("self_rec fib(30): {ms} ms");

    // 1-call recursion with multiplication (factorial).
    let fact = engine
        .eval_value("function fact(n) { if (n <= 1) return 1; return n * fact(n - 1); } fact(12);")
        .unwrap()
        .ok()
        .expect("fact threw");
    assert_eq!(as_num(fact), 479_001_600.0);

    // 2-arg recursion (binomial coefficient).
    let comb = engine
        .eval_value(
            "function comb(n, k) { if (k === 0 || k === n) return 1; return comb(n - 1, k - 1) + comb(n - 1, k); } comb(10, 4);",
        )
        .unwrap()
        .ok()
        .expect("comb threw");
    assert_eq!(as_num(comb), 210.0);

    // Rebinding self falls back to regular JS semantics.
    let rebound = engine
        .eval_value(
            "function rf(n) { return n < 2 ? n : rf(n - 1) + rf(n - 2); } const orig = rf; rf = () => 99; orig(5);",
        )
        .unwrap()
        .ok()
        .expect("rebound threw");
    assert_eq!(as_num(rebound), 198.0);

    // Overflow / non-integer falls back cleanly.
    let non_int = engine
        .eval_value("function g(n) { return n < 1 ? n : g(n - 1) + 1; } g(2.5);")
        .unwrap()
        .ok()
        .expect("non-int threw");
    assert_eq!(as_num(non_int), 2.5);

    // Excessive recursion still throws RangeError.
    let mut engine_err = Engine::new();
    engine_err.set_tier(Tier::Jit);
    let err = engine_err
        .eval_value("function inf(n) { return n < 0 ? 0 : inf(n + 1); } inf(0);")
        .unwrap();
    assert!(err.is_err(), "infinite recursion must throw");
}
