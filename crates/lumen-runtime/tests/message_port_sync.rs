use lumen_runtime::Runtime;

#[test]
fn same_realm_posts_are_readable_before_delivery_tasks() {
    Runtime::new()
        .eval_module(
            r#"
        import { MessageChannel, receiveMessageOnPort as read } from "node:worker_threads";
        for (const start of [false, true]) {
            const { port1: a, port2: b } = new MessageChannel();
            const value = { n: 1 };
            a.postMessage(value);
            value.n++;
            if (start) b.start();
            if (read(b)?.message.n !== 1 || read(b) !== undefined) throw Error("sync clone");
            const log = [];
            b.onmessage = e => log.push(e.data);
            a.postMessage("same");
            if (read(b)?.message !== "same") throw Error("started read");
            setTimeout(() => log.push("between"), 0);
            a.postMessage("same");
            await new Promise(resolve => setTimeout(resolve, 30));
            if (log.join() !== "between,same" || read(b) !== undefined) throw Error(log);
            a.close();
            b.close();
        }
    "#,
            "port_sync.mjs",
        )
        .unwrap();
}
