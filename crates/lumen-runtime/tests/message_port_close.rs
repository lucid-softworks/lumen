use lumen_runtime::Runtime;

#[test]
fn closing_a_message_port_notifies_both_ports() {
    Runtime::new()
        .eval_module(
            r#"
            import { receiveMessageOnPort } from "node:worker_threads";
            const wait = (ms) => new Promise((done) => setTimeout(done, ms));
            async function check(label, act, expected) {
                const { port1, port2 } = new MessageChannel();
                const log = [];
                for (const [name, port] of [["1", port1], ["2", port2]]) {
                    port.addEventListener("message", (event) => log.push(name + ":" + event.data));
                    port.addEventListener("close", (event) => log.push(event.type + name));
                }
                act(port1, port2, log);
                log.push("sync");
                await wait(30);
                if (log.join(" ") !== expected) throw Error(`${label}: ${log.join(" ")}`);
            }

            await check("started", (a, b) => { a.start(); b.start(); a.close(); }, "sync close1 close2");
            await check("not started", (a) => a.close(), "sync close1 close2");
            await check("repeated", (a, b) => { a.close(); a.close(); b.close(); }, "sync close1 close2");
            // Messages posted before the close still arrive, and come first.
            await check("messages", (a, b) => {
                b.start();
                a.postMessage("x");
                a.postMessage("y");
                a.close();
            }, "sync 2:x 2:y close1 close2");
            await check("late start", (a, b) => {
                a.postMessage("x");
                a.close();
                setTimeout(() => b.start(), 5);
            }, "sync close1 2:x close2");
            // start() has scheduled the messages, but not delivered them, when the close arrives.
            for (const [label, act] of [
                ["close, then start", (a, b) => { a.close(); b.start(); }],
                ["start, then close", (a, b) => { b.start(); a.close(); }],
            ]) {
                const { port1, port2 } = new MessageChannel();
                const log = [];
                port2.addEventListener("message", (event) => log.push(event.data));
                port2.addEventListener("close", () => log.push("close"));
                port1.postMessage("x");
                port1.postMessage("y");
                await wait(10);
                act(port1, port2);
                await wait(30);
                if (log.join(" ") !== "x y close") throw Error(`${label}: ${log.join(" ")}`);
            }
            await check("receiveMessageOnPort", (a, b, log) => {
                a.postMessage("x");
                a.close();
                setTimeout(() => log.push("received:" + receiveMessageOnPort(b).message), 5);
            }, "sync close1 received:x close2");
            await check("closed receiver", (a, b) => {
                a.start();
                b.postMessage("x");
                a.close();
            }, "sync close1 close2");
            await check("onclose", (a, b, log) => {
                b.onclose = () => log.push("handler");
                a.close();
            }, "sync close1 close2 handler");
            "#,
            "message_port_close.mjs",
        )
        .unwrap();
}
