use lumen_runtime::Runtime;

#[test]
fn replacing_global_timers_does_not_intercept_port_tasks() {
    Runtime::new()
        .eval_module(
            r#"
            import { MessageChannel, receiveMessageOnPort } from "node:worker_threads";
            const realTimer = globalThis.setTimeout;
            const wait = () => new Promise(resolve => realTimer(resolve, 30));
            let intercepted = 0;
            const log = [];
            globalThis.setTimeout = () => { intercepted++; };
            try {
                const { port1, port2 } = new MessageChannel();
                port1.on("message", value => log.push(value));
                port1.on("close", () => log.push("closed"));
                port2.postMessage("first");
                port2.postMessage("second");
                port2.close();
                if (log.length) throw Error("synchronous delivery");
                await wait();
                if (log.join() !== "first,second,closed") throw Error(log);

                const { port1: reader, port2: writer } = new MessageChannel();
                reader.on("close", () => log.push("drained"));
                writer.postMessage(42);
                writer.close();
                await wait();
                if (receiveMessageOnPort(reader)?.message !== 42) throw Error("lost queued message");
                reader.on("message", () => log.push("duplicate"));
                await wait();
                if (log.at(-1) !== "drained" || intercepted) throw Error("intercepted port timer");
            } finally {
                globalThis.setTimeout = realTimer;
            }
            "#,
            "port-timers.mjs",
        )
        .unwrap();
}
