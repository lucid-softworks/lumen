use lumen_runtime::Runtime;

#[test]
fn node_port_listener_aliases_share_registrations_and_refs() {
    Runtime::new()
        .eval_module(
            r#"
            import { MessageChannel } from "node:worker_threads";
            const { port1, port2 } = new MessageChannel();
            const log = [];
            function record(value) { log.push(value); }
            if (port1.addListener("message", record) !== port1 || !port1.hasRef())
                throw Error("addListener");
            port1.off("message", record);
            port1.on("message", record);
            if (port1.removeListener("message", record) !== port1 || port1.hasRef())
                throw Error("removeListener");
            port1.addListener("message", record);
            port2.postMessage("ready");
            await new Promise(resolve => setTimeout(resolve, 30));
            if (log.join() !== "ready") throw Error(log);
            port1.close();
            port2.close();
            "#,
            "port_aliases.mjs",
        )
        .unwrap();
}
