use lumen_runtime::Runtime;

#[test]
fn one_shot_listeners_remove_the_exact_registration_before_dispatch() {
    Runtime::new()
        .eval_module(
            r#"
            import { MessageChannel, receiveMessageOnPort } from "node:worker_threads";
            const { port1, port2 } = new MessageChannel();
            const log = [];
            function record(value) { log.push([value, this === port1, this.hasRef()].join()); }
            port1.once("message", record).off("message", record);
            if (port1.hasRef()) throw Error("off did not remove once");
            port1.once("message", record).on("message", record);
            port2.postMessage("a");
            port2.postMessage("b");
            await new Promise(resolve => setTimeout(resolve, 30));
            port1.off("message", record).once("message", record);
            port2.postMessage("c");
            port2.postMessage("d");
            await new Promise(resolve => setTimeout(resolve, 30));
            if (log.join("|") !== "a,true,true|a,true,true|b,true,true|c,true,false")
                throw Error(log);
            if (receiveMessageOnPort(port1)?.message !== "d") throw Error("lost queued message");
            port1.close();
            port2.close();
            "#,
            "port_once.mjs",
        )
        .unwrap();
}
