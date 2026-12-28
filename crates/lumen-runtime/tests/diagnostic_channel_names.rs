use lumen_runtime::Runtime;

#[test]
fn diagnostic_channel_names() {
    let source = r#"
        import dc from "node:diagnostics_channel";
        function invalid(fn) {
            let error;
            try { fn(); } catch (e) { error = e; }
            if (!(error instanceof TypeError) || error.code !== "ERR_INVALID_ARG_TYPE") throw Error("wrong argument error");
        }
        const listener = () => {};
        for (const name of [null, undefined, 1, {}, false]) {
            invalid(() => dc.channel(name));
            invalid(() => dc.subscribe(name, listener));
            invalid(() => dc.unsubscribe(name, listener));
            if (dc.hasSubscribers(name)) throw Error("unexpected subscription");
        }
        const symbol = Symbol("test-channel");
        if (dc.channel(symbol) === dc.channel(Symbol("test-channel")) ||
            dc.channel(symbol) === dc.channel("test-channel")) throw Error("channel names collided");
        for (const name of ["test-channel", symbol]) {
            const channel = dc.channel(name);
            invalid(() => channel.subscribe(null));
            invalid(() => dc.subscribe(name, 42));
            dc.subscribe(name, listener);
            if (dc.channel(name) !== channel || !channel.hasSubscribers) throw Error("channel identity");
            if (!dc.unsubscribe(name, listener) || dc.unsubscribe(name, listener)) throw Error("unsubscribe");
        }
    "#;
    Runtime::new()
        .eval_module(source, "diagnostic_channel_names.mjs")
        .unwrap();
}
