use lumen_runtime::Runtime;

#[test]
fn diagnostics_run_stores() {
    let source = r#"
        import dc from "node:diagnostics_channel";
        const channel = dc.channel("lumen.runStores");
        const log = [];
        let active = "outside";
        function makeStore() {
            return {
                run(value, fn) {
                    const previous = active;
                    active = value;
                    try { return fn(); } finally { active = previous; }
                },
            };
        }
        const inner = makeStore(), outer = makeStore();
        channel.bindStore(inner, value => active + "/" + value);
        channel.bindStore(outer, () => "outer");
        if (!dc.hasSubscribers(channel.name)) throw Error("bound stores should activate channel");
        const listener = value => log.push("publish:" + value + ":" + active);
        channel.subscribe(listener);
        const receiver = {};
        const result = channel.runStores("ctx", function (n) {
            if (this !== receiver) throw Error("wrong receiver");
            log.push("callback:" + active);
            return n + 1;
        }, receiver, 41);
        if (result !== 42 || active !== "outside") throw Error("return or restore");
        if (log.join(",") !== "publish:ctx:outer/ctx,callback:outer/ctx") throw Error(log.join(","));
        channel.unbindStore(outer);
        channel.unbindStore(inner);
        channel.runStores("plain", () => {});
        if (log[2] !== "publish:plain:outside") throw Error("missing publish without stores");
        channel.unsubscribe(listener);
        if (channel.hasSubscribers) throw Error("still active");
    "#;
    Runtime::new()
        .eval_module(source, "diagnostics_run_stores.mjs")
        .unwrap();
}
