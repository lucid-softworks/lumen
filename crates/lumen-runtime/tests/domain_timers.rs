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
