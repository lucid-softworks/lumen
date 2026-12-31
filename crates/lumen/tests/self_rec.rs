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

    // Non-Linear2 shape (1-call multiplication): verify it keeps working normally.
    assert_eq!(
        eval_ok(
            &mut engine,
            "function fact(n) { if (n <= 1) return 1; return n * fact(n - 1); } fact(12);",
        ),
        "479001600"
    );

    // Non-Linear2 shape (2-arg recursion): verify it keeps working normally.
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

#[test]
fn self_rec_preserves_negative_zero_and_shadowed_param() {
    let cases = [
        ("function f(n) { return n === 0 ? -n : f(n - 1); } Object.is(f(2), -0);", "true"),
        ("function m(n) { return n === 0 ? n * -2 : m(n - 1); } Object.is(m(2), -0);", "true"),
        ("function ml(n) { return n === 0 ? -2 * n : ml(n - 1); } Object.is(ml(2), -0);", "true"),
        ("function m2(a, b) { return a === 0 ? a * b : m2(a - 1, b); } Object.is(m2(2, -3), -0);", "true"),
        // Linear2 multiplication producing -0: f(0)*f(2) = 0*(-1*1) = -0, so 1/f(3) === -Infinity.
        ("function f(n) { return n < 2 ? n : f(n - 3) * f(n - 1); } 1 / f(3);", "-Infinity"),
        // Linear2 with constant base case.
        ("function c(n) { return n < 1 ? 1 : c(n - 1) + c(n - 1); } c(19);", "524288"),
        // Out-of-range recursive arguments must bail out before the base case to match JS Number rounding.
        ("function f(n) { return n < -2 ? n : f(n - 9007199254740991) - f(n - 9007199254740990); } f(-2);", "0"),
        // Product equal to i64::MIN (-2^63) must not panic in debug or bypass the range check in release.
        ("function f(n) { return n < 2147483649 ? n : f(n - 1) * f(n - 6442450945); } f(2147483649) === -(2 ** 63);", "true"),
    ];
    for (src, want) in cases {
        let mut interp = Engine::new();
        interp.set_tier(Tier::Interp);
        interp.set_tier_threshold(0);
        let expected = eval_ok(&mut interp, src);
        assert_eq!(expected, want, "interp baseline failed for {src}");

        let mut jit = Engine::new();
        jit.set_tier(Tier::Jit);
        jit.set_tier_threshold(0);
        assert_eq!(eval_ok(&mut jit, src), expected, "jit mismatch for {src}");
    }

    let shadow = "function g(g) { return g < 1 ? 0 : g(g - 1); } g(2);";
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut e = Engine::new();
        e.set_tier(tier);
        e.set_tier_threshold(0);
        match e.eval(shadow, false).unwrap() {
            Completion::Throw { name, .. } => {
                assert_eq!(name, "TypeError", "tier {tier:?} threw wrong error {name}")
            }
            Completion::Value(v) => panic!("tier {tier:?} returned {v} instead of TypeError"),
        }
    }
}
