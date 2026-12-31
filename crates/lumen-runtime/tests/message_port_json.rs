use lumen_runtime::Runtime;

#[test]
fn only_user_properties_are_enumerable_on_ports() {
    Runtime::new()
        .eval_module(
            r#"
            import { MessageChannel as NodeChannel } from "node:worker_threads";
            for (const Channel of [MessageChannel, NodeChannel]) {
                const { port1, port2 } = new Channel();
                port2.postMessage("pending");
                if (Object.keys(port1).length || JSON.stringify({ port: port1 }) !== '{"port":{}}')
                    throw Error("exposed internal state");
                port1.label = "user";
                if (JSON.stringify(port1) !== '{"label":"user"}') throw Error("lost user fields");
                port1.close();
                port2.close();
            }
            "#,
            "port_json.mjs",
        )
        .unwrap();
}
