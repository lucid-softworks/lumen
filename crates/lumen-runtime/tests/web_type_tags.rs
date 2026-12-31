use lumen_runtime::{Completion, Runtime};

#[test]
fn event_and_channel_interfaces_have_their_type_tag() {
    let result = Runtime::new()
        .eval(
            r#"
            const channel = new BroadcastChannel("example");
            const values = {
                BroadcastChannel: channel,
                CloseEvent: new CloseEvent("close"),
                CustomEvent: new CustomEvent("custom"),
                ErrorEvent: new ErrorEvent("error"),
                MessageEvent: new MessageEvent("message"),
                PromiseRejectionEvent: new PromiseRejectionEvent("unhandledrejection", { promise: Promise.resolve() }),
            };
            channel.close();
            for (const [name, value] of Object.entries(values)) {
                for (const object of [value, globalThis[name].prototype]) {
                    const tag = Object.prototype.toString.call(object);
                    if (tag !== `[object ${name}]`) throw Error(`${name}: ${tag}`);
                }
                const { value: tag, writable, enumerable, configurable } =
                    Object.getOwnPropertyDescriptor(globalThis[name].prototype, Symbol.toStringTag);
                if (tag !== name || writable || enumerable || !configurable) throw Error(`${name} descriptor`);
            }
            "#,
        )
        .unwrap();
    if let Completion::Throw { name, message } = result {
        panic!("{name}: {message}");
    }
}
