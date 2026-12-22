use lumen_runtime::Runtime;

#[test]
fn event_loop_delay() {
    Runtime::new()
        .eval_module(
            r#"
            import {monitorEventLoopDelay, createHistogram} from "node:perf_hooks";
            const h = monitorEventLoopDelay({resolution: 5});
            if (!h.enable() || h.enable()) throw Error("enable");
            const end = performance.now() + 30;
            while (performance.now() < end) {}
            await new Promise(resolve => setTimeout(resolve, 15));
            if (!h.disable() || h.disable()) throw Error("disable");
            if (!h.count || h.max < 25000000 || h.min > h.mean || h.mean > h.max)
                throw Error("stall " + h.max);
            h.reset();
            await new Promise(resolve => setTimeout(resolve, 10));
            if (h.count || h.max) throw Error("disabled monitor");
            const manual = createHistogram();
            manual.record(1);
            manual.record(3);
            if (manual.count !== 2 || manual.mean !== 2 || manual.stddev !== 1
                || manual.percentile(100) !== 3) throw Error("manual histogram");
            "#,
            "event_loop_delay.mjs",
        )
        .unwrap();
}
