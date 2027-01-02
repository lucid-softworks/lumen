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

#[test]
fn event_target_once_listener_unrefs_and_preserves_queued_message() {
    use lumen_host::Tier;

    let source = r#"
        import { MessageChannel, receiveMessageOnPort } from "node:worker_threads";

        // Case 1: single EventTarget { once: true } handleEvent listener (#1684).
        {
            const { port1: p, port2: q } = new MessageChannel();
            try {
                const log = [];
                let refInCb = null;
                p.addEventListener("message", {
                    handleEvent(ev) {
                        refInCb = p.hasRef();
                        log.push(ev.data);
                    },
                }, { once: true });
                q.postMessage("first");
                q.postMessage("next");
                await new Promise(r => setTimeout(r, 50));
                if (
                    JSON.stringify(log) !== '["first"]'
                    || refInCb !== false
                    || p.hasRef() !== false
                    || receiveMessageOnPort(p)?.message !== "next"
                ) {
                    throw Error(`case1: log=${JSON.stringify(log)} refInCb=${refInCb} hasRef=${p.hasRef()}`);
                }
            } finally {
                p.close();
                q.close();
            }
        }

        // Case 2: control with a second active listener keeps port referenced and drains.
        {
            const { port1: p, port2: q } = new MessageChannel();
            try {
                const log = [];
                const stay = ev => log.push("stay:" + ev.data);
                p.addEventListener("message", {
                    handleEvent(ev) { log.push("once:" + ev.data); },
                }, { once: true });
                p.addEventListener("message", stay);
                q.postMessage("first");
                q.postMessage("next");
                await new Promise(r => setTimeout(r, 50));
                if (
                    JSON.stringify(log) !== '["once:first","stay:first","stay:next"]'
                    || p.hasRef() !== true
                    || receiveMessageOnPort(p) !== undefined
                ) {
                    throw Error(`case2: log=${JSON.stringify(log)} hasRef=${p.hasRef()}`);
                }
                p.removeEventListener("message", stay);
                if (p.hasRef() !== false) throw Error("case2: active removal did not unref");
            } finally {
                p.close();
                q.close();
            }
        }

        // Case 3: explicit ref() inside once callback survives while port stays stopped.
        {
            const { port1: p, port2: q } = new MessageChannel();
            try {
                p.addEventListener("message", () => { p.ref(); }, { once: true });
                q.postMessage("a");
                q.postMessage("b");
                await new Promise(r => setTimeout(r, 50));
                if (p.hasRef() !== true || receiveMessageOnPort(p)?.message !== "b") {
                    throw Error(`case3: hasRef=${p.hasRef()}`);
                }
            } finally {
                p.close();
                q.close();
            }
        }

        // Case 4: re-adding a listener inside once callback keeps port referenced and drains.
        {
            const { port1: p, port2: q } = new MessageChannel();
            try {
                const log = [];
                const next = ev => log.push(ev.data);
                p.addEventListener("message", () => { p.addEventListener("message", next); }, { once: true });
                q.postMessage("first");
                q.postMessage("next");
                await new Promise(r => setTimeout(r, 50));
                if (
                    JSON.stringify(log) !== '["next"]'
                    || p.hasRef() !== true
                    || receiveMessageOnPort(p) !== undefined
                ) {
                    throw Error(`case4: log=${JSON.stringify(log)} hasRef=${p.hasRef()}`);
                }
            } finally {
                p.close();
                q.close();
            }
        }

        // Case 5: single { capture: true, once: true } listener also unrefs and stops.
        {
            const { port1: p, port2: q } = new MessageChannel();
            try {
                const log = [];
                p.addEventListener("message", ev => log.push(ev.data), { capture: true, once: true });
                q.postMessage("first");
                q.postMessage("next");
                await new Promise(r => setTimeout(r, 50));
                if (
                    JSON.stringify(log) !== '["first"]'
                    || p.hasRef() !== false
                    || receiveMessageOnPort(p)?.message !== "next"
                ) {
                    throw Error(`case5: log=${JSON.stringify(log)} hasRef=${p.hasRef()}`);
                }
            } finally {
                p.close();
                q.close();
            }
        }
        "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        Runtime::with_tier(Some(tier))
            .eval_module(source, "port_event_target_once.mjs")
            .unwrap();
    }
}

#[test]
fn event_target_once_removal_does_not_read_target_properties() {
    use lumen_host::Tier;

    let source = r#"
        import { MessageChannel, receiveMessageOnPort } from "node:worker_threads";

        // Boot handoff must be deleted before user code runs.
        if ("__lumenRegisterMessageEmptyHook" in globalThis) {
            throw Error("boot hook handoff leaked onto globalThis");
        }

        // Plain EventTarget with a non-callable _onMessageListenersEmpty property.
        {
            const t = new EventTarget();
            t._onMessageListenersEmpty = true;
            let n = 0;
            t.addEventListener("message", () => n++, { once: true });
            t.dispatchEvent(new Event("message"));
            if (n !== 1) throw Error(`non-callable prop broke dispatch: n=${n}`);
        }

        // Plain EventTarget with a throwing getter for _onMessageListenersEmpty.
        {
            const t = new EventTarget();
            let reads = 0;
            Object.defineProperty(t, "_onMessageListenersEmpty", {
                get() {
                    reads++;
                    throw new Error("getter touched");
                },
            });
            let n = 0;
            const fn = () => n++;
            t.addEventListener("message", fn, { once: true });
            t.dispatchEvent(new Event("message"));
            if (n !== 1 || reads !== 0) {
                throw Error(`once removal touched getter: n=${n} reads=${reads}`);
            }
            const stay = () => {};
            t.addEventListener("message", stay);
            t.removeEventListener("message", stay);
            if (reads !== 0) throw Error(`removeEventListener touched getter: reads=${reads}`);
        }

        // MessagePort still stops and unrefs if the public hook property is shadowed.
        {
            const { port1: p, port2: q } = new MessageChannel();
            try {
                const log = [];
                p._onMessageListenersEmpty = () => {};
                p.addEventListener("message", ev => log.push(ev.data), { once: true });
                q.postMessage("first");
                q.postMessage("next");
                await new Promise(r => setTimeout(r, 50));
                if (
                    JSON.stringify(log) !== '["first"]'
                    || p.hasRef() !== false
                    || receiveMessageOnPort(p)?.message !== "next"
                ) {
                    throw Error(`shadowed hook prop broke cleanup: log=${JSON.stringify(log)} hasRef=${p.hasRef()}`);
                }
            } finally {
                p.close();
                q.close();
            }
        }

        // Shadowing public unref() preserves reference state while still stopping delivery.
        {
            const { port1: p, port2: q } = new MessageChannel();
            try {
                const log = [];
                p.unref = () => {};
                p.addEventListener("message", ev => log.push(ev.data), { once: true });
                q.postMessage("first");
                q.postMessage("next");
                await new Promise(r => setTimeout(r, 50));
                if (
                    JSON.stringify(log) !== '["first"]'
                    || p.hasRef() !== true
                    || receiveMessageOnPort(p)?.message !== "next"
                ) {
                    throw Error(`shadowed unref mismatch: log=${JSON.stringify(log)} hasRef=${p.hasRef()}`);
                }
            } finally {
                delete p.unref;
                p.close();
                q.close();
            }
        }

        // Overwriting channel.port1/port2 must not break the captured empty hook.
        {
            const c = new MessageChannel();
            const p = c.port1;
            const q = c.port2;
            c.port1 = null;
            c.port2 = null;
            try {
                const noop = () => {};
                p.addEventListener("message", noop);
                if (p.hasRef() !== true) throw Error("reassigned channel: add did not ref");
                p.removeEventListener("message", noop);
                if (p.hasRef() !== false) throw Error("reassigned channel: remove did not unref");

                const log = [];
                p.addEventListener("message", ev => log.push(ev.data), { once: true });
                q.postMessage("first");
                q.postMessage("next");
                await new Promise(r => setTimeout(r, 50));
                if (
                    JSON.stringify(log) !== '["first"]'
                    || p.hasRef() !== false
                    || receiveMessageOnPort(p)?.message !== "next"
                ) {
                    throw Error(`reassigned channel once mismatch: log=${JSON.stringify(log)} hasRef=${p.hasRef()}`);
                }
            } finally {
                p.close();
                q.close();
            }
        }
        "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        Runtime::with_tier(Some(tier))
            .eval_module(source, "port_private_hook.mjs")
            .unwrap();
    }
}
