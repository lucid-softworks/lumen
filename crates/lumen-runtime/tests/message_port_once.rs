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
            if (log.join() !== "a,true,false" || port1.hasRef()) throw Error(log);
            if (receiveMessageOnPort(port1)?.message !== "b") throw Error("lost queued message");
            const persistent = value => log.push(value);
            port1.on("message", persistent).once("message", persistent);
            port1.once("message", record).once("message", record);
            port2.postMessage("c");
            port2.postMessage("d");
            await new Promise(resolve => setTimeout(resolve, 30));
            if (log.join("|") !== "a,true,false|c|c,true,true|d") throw Error(log);
            port1.off("message", persistent);
            if (port1.hasRef()) throw Error("duplicate listener retained");
            port1.close();
            port2.close();
            "#,
            "port_once.mjs",
        )
        .unwrap();
}

#[test]
fn node_and_event_target_listeners_share_callback_identity() {
    Runtime::new()
        .eval_module(
            r#"
            import { MessageChannel, receiveMessageOnPort } from "node:worker_threads";
            const { port1: p, port2: q } = new MessageChannel();
            const seen = [];
            function record(x) { seen.push(typeof x === "object" ? "event:" + x.data : x); }
            try {
                p.once("message", record);
                p.addEventListener("message", record);
                q.postMessage("a");
                q.postMessage("b");
                await new Promise(resolve => setTimeout(resolve, 30));
                if (seen.join() !== "a" || p.hasRef() || receiveMessageOnPort(p)?.message !== "b")
                    throw Error("node first: " + seen);

                p.addEventListener("message", record);
                p.once("message", record);
                p.once("message", x => seen.push("other:" + x));
                q.postMessage("c");
                q.postMessage("d");
                await new Promise(resolve => setTimeout(resolve, 30));
                if (seen.join() !== "a,event:c,other:c,event:d" || !p.hasRef())
                    throw Error("web first: " + seen);
                p.off("message", record);
                if (p.hasRef()) throw Error("off did not remove web listener");
                p.once("message", record);
                p.removeEventListener("message", record);
                if (p.hasRef()) throw Error("removeEventListener did not remove once");
            } finally {
                p.close();
                q.close();
            }
            "#,
            "port_mixed.mjs",
        )
        .unwrap();
}

#[test]
fn message_port_reads_capture_once_per_operation() {
    Runtime::new()
        .eval_module(
            r#"
            import { MessageChannel } from "node:worker_threads";
            const { port1, port2 } = new MessageChannel();
            function listener() {}
            for (const capture of [true, false]) {
                let reads = 0;
                const options = { get capture() { return ++reads === 1 ? capture : !capture; } };
                port1.addEventListener("message", listener, options);
                if (reads !== 1 || !port1.hasRef()) throw Error("add capture");
                reads = 0;
                port1.removeEventListener("message", listener, options);
                if (reads !== 1 || port1.hasRef()) throw Error("remove capture");
            }
            port1.close();
            port2.close();
            "#,
            "port_capture.mjs",
        )
        .unwrap();
}

#[test]
fn aborting_a_duplicate_registration_leaves_the_message_queued() {
    use lumen_host::Tier;

    let source = r#"
        import { MessageChannel, receiveMessageOnPort } from "node:worker_threads";
        for (const method of [null, "once", "on"]) {
            const { port1: p, port2: q } = new MessageChannel();
            try {
                const controller = new AbortController();
                let calls = 0;
                function listener() { calls++; }
                p.once("message", listener);
                p.addEventListener("message", listener, { signal: controller.signal });
                if (method) {
                    p.off("message", listener);
                    p[method]("message", listener);
                }
                controller.abort();
                if (p.hasRef()) throw Error("aborted listener retained: " + method);
                q.postMessage("hello");
                await new Promise(resolve => setTimeout(resolve, 30));
                if (calls || receiveMessageOnPort(p)?.message !== "hello")
                    throw Error("aborted listener consumed a message: " + method);
            } finally {
                p.close();
                q.close();
            }
        }

        const { port1: p, port2: q } = new MessageChannel();
        try {
            const controller = new AbortController();
            function listener() { throw Error("removed listener ran"); }
            p.once("message", listener);
            p.addEventListener("message", listener, { signal: controller.signal });
            p.off("message", listener);
            let received;
            p.once("message", value => { received = value; });
            controller.abort();
            if (!p.hasRef()) throw Error("unrelated listener removed");
            q.postMessage("control");
            await new Promise(resolve => setTimeout(resolve, 30));
            if (received !== "control") throw Error("unrelated listener did not run");
        } finally {
            p.close();
            q.close();
        }

        const channel = new MessageChannel();
        try {
            const port = channel.port1;
            const controller = new AbortController();
            function listener() {}
            port.on("message", listener);
            port.addEventListener("message", listener, { capture: true });
            port.addEventListener("message", listener, { capture: true, signal: controller.signal });
            controller.abort();
            if (!port.hasRef()) throw Error("non-capturing listener removed");
            port.off("message", listener);
            if (port.hasRef()) throw Error("capturing listener retained");
        } finally {
            channel.port1.close();
            channel.port2.close();
        }
        "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        Runtime::with_tier(Some(tier))
            .eval_module(source, "port_abort_duplicate.mjs")
            .unwrap();
    }
}
