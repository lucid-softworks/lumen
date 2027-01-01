use lumen_host::Tier;
use lumen_runtime::Runtime;

fn check_message_dispatch(tier: Tier) {
    Runtime::with_tier(Some(tier))
        .eval_module(
            r#"
            import { MessageChannel } from "node:worker_threads";
            for (const capture of [false, true]) {
                for (const nextCapture of [false, true]) {
                    const { port1, port2 } = new MessageChannel();
                    const seen = [];
                    try {
                        port1.addEventListener("message", event => {
                            seen.push(event.data);
                            port1.addEventListener("message", next => seen.push(next.data),
                                { capture: nextCapture, once: true });
                        }, { capture, once: true });
                        port2.postMessage("first");
                        port2.postMessage("next");
                        await new Promise(resolve => setTimeout(resolve, 30));
                        if (seen.join() !== "first,next")
                            throw Error(`${capture} -> ${nextCapture}: ${seen}`);
                    } finally {
                        port1.close();
                        port2.close();
                    }
                }
            }
            "#,
            "port_dispatch.mjs",
        )
        .unwrap();
}

#[test]
fn listeners_start_with_the_next_message_interp() {
    check_message_dispatch(Tier::Interp);
}

#[test]
fn listeners_start_with_the_next_message_bytecode() {
    check_message_dispatch(Tier::Bytecode);
}

#[test]
fn listeners_start_with_the_next_message_jit() {
    check_message_dispatch(Tier::Jit);
}

#[test]
fn capture_can_replace_a_pending_node_listener() {
    Runtime::new()
        .eval_module(
            r#"
            import { MessageChannel } from "node:worker_threads";
            const { port1, port2 } = new MessageChannel();
            const seen = [];
            const record = data => seen.push("node:" + data);
            try {
                port1.once("message", record);
                port1.addEventListener("message", event => seen.push("web:" + event.data));
                port1.addEventListener("message", event => {
                    seen.push("capture:" + event.data);
                    port1.off("message", record);
                    port1.once("message", record);
                }, { capture: true, once: true });
                port2.postMessage("first");
                port2.postMessage("next");
                await new Promise(resolve => setTimeout(resolve, 30));
                if (seen.join() !== "capture:first,web:first,web:next,node:next")
                    throw Error(seen);
            } finally {
                port1.close();
                port2.close();
            }
            "#,
            "port_replace.mjs",
        )
        .unwrap();
}
