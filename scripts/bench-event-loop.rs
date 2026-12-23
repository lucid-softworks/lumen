// From the repository root:
// rustc --edition 2021 -O scripts/bench-event-loop.rs -o target/bench-event-loop
// target/bench-event-loop <baseline CLI> <candidate CLI> [bun]
use std::process::Command;

fn main() {
    let bins: Vec<_> = std::env::args_os().skip(1).collect();
    assert!(!bins.is_empty(), "provide at least one runtime executable");
    println!("Median milliseconds in argument order: {bins:?}");
    for case in ["burst", "chain", "unref", "cancel", "timers", "mixed", "io"] {
        let mut samples = vec![Vec::new(); bins.len()];
        // Discard one warm-up per binary and rotate launch order each round.
        for round in 0..=9 {
            for j in 0..bins.len() {
                let i = (j + round) % bins.len();
                let result = Command::new(&bins[i])
                    .args(["scripts/bench-event-loop.js", case])
                    .output()
                    .expect("launch runtime");
                assert!(
                    result.status.success(),
                    "{case} failed for {:?}: {}",
                    bins[i],
                    String::from_utf8_lossy(&result.stderr)
                );
                let ms: f64 = String::from_utf8(result.stdout)
                    .unwrap()
                    .trim()
                    .parse()
                    .expect("workload must complete and print exactly one duration");
                assert!(ms.is_finite() && ms > 0.0);
                if round > 0 {
                    samples[i].push(ms);
                }
            }
        }
        print!("{case:8}");
        for values in &mut samples {
            values.sort_by(f64::total_cmp);
            print!(" {:9.3}", values[values.len() / 2]);
        }
        println!();
    }
}
