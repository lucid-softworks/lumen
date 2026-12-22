use lumen_runtime::Runtime;

#[test]
fn domain_timers() {
    Runtime::new()
        .eval_module(
            r#"
            import domain from "node:domain";
            const outer = domain.create(), inner = domain.create();
            const seen = [];
            for (const d of [outer, inner]) d.on("error", err => {
              if (process.domain === d || err.domain !== d) throw Error("wrong domain");
              seen.push(err.message);
            });
            outer.run(() => {
              inner.run(() => setTimeout(msg => { throw Error(msg); }, 1, "timeout"));
              setImmediate(() => { throw Error("immediate"); });
              const id = setInterval(() => { clearInterval(id); throw Error("interval"); }, 2);
            });
            await new Promise(resolve => setTimeout(resolve, 30));
            if (process.domain || seen.sort().join() !== "immediate,interval,timeout") throw Error(seen.join());
            "#,
            "domain_timers.mjs",
        )
        .unwrap();
}

#[test]
fn overdue_and_queued_timer_cancellation_matches_node() {
    let source = include_str!("fixtures/timer_cancellation.mjs");
    let reference = std::process::Command::new("node")
        .args(["--input-type=module", "-e", source])
        .output()
        .expect("Node.js is required for timer cancellation differential tests");

    assert!(
        reference.status.success(),
        "{}",
        String::from_utf8_lossy(&reference.stderr)
    );

    Runtime::new()
        .eval_module(source, "timer_cancellation.mjs")
        .unwrap();
}
