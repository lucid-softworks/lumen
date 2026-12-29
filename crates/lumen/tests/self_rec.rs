use lumen::{bytecode::Tier, Completion, Engine};

fn eval_ok(engine: &mut Engine, src: &str) -> String {
    match engine.eval(src, false).unwrap() {
        Completion::Value(v) => v,
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}

#[test]
fn self_rec_accelerates_numeric_recursion_and_preserves_edge_cases() {
    let mut engine = Engine::new();
    engine.set_tier(Tier::Jit);
    let t0 = std::time::Instant::now();
    let res = eval_ok(
        &mut engine,
        "function fib(n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); } fib(30);",
    );
    let ms = t0.elapsed().as_millis();
    assert_eq!(res, "832040");
    eprintln!("self_rec fib(30): {ms} ms");

    // 1-call recursion with multiplication (factorial).
    assert_eq!(
        eval_ok(
            &mut engine,
            "function fact(n) { if (n <= 1) return 1; return n * fact(n - 1); } fact(12);",
        ),
        "479001600"
    );

    // 2-arg recursion (binomial coefficient).
    assert_eq!(
        eval_ok(
            &mut engine,
            "function comb(n, k) { if (k === 0 || k === n) return 1; return comb(n - 1, k - 1) + comb(n - 1, k); } comb(10, 4);",
        ),
        "210"
    );

    // Rebinding self falls back to regular JS semantics.
    assert_eq!(
        eval_ok(
            &mut engine,
            "function rf(n) { return n < 2 ? n : rf(n - 1) + rf(n - 2); } const orig = rf; rf = () => 99; orig(5);",
        ),
        "198"
    );

    // Overflow / non-integer falls back cleanly.
    assert_eq!(
        eval_ok(
            &mut engine,
            "function g(n) { return n < 1 ? n : g(n - 1) + 1; } g(2.5);",
        ),
        "2.5"
    );

    // Excessive recursion still throws RangeError (use a 16 MiB stack for unoptimized debug CI builds).
    let threw = std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            let mut engine_err = Engine::new();
            engine_err.set_tier(Tier::Jit);
            matches!(
                engine_err
                    .eval(
                        "function inf(n) { return n < 0 ? 0 : inf(n + 1); } inf(0);",
                        false,
                    )
                    .unwrap(),
                Completion::Throw { .. }
            )
        })
        .unwrap()
        .join()
        .unwrap();
    assert!(threw, "infinite recursion must throw");
}
