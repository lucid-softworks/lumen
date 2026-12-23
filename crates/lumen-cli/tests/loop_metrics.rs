#[test]
fn node_timing_returns_live_independent_snapshots() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args([
            "-e",
            r#"
const {nodeTiming} = require('node:perf_hooks').performance;
const before = nodeTiming.uvMetricsInfo;
setImmediate(() => {
    const after = nodeTiming.uvMetricsInfo;
    console.log(after.loopCount > before.loopCount, after.events > before.events,
        Number.isInteger(after.eventsWaiting), after.eventsWaiting >= before.eventsWaiting);
    after.events = -1;
    console.log(nodeTiming.uvMetricsInfo.events >= 0);
});
"#,
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "true true true true\ntrue\n"
    );
}
