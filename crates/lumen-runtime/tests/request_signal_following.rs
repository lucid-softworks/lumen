use lumen_runtime::Runtime;

#[test]
fn request_signals_follow_the_source_without_sharing_identity() {
    Runtime::new()
        .eval_module(
            r#"
            const url = "http://localhost/";
            const c = new AbortController();
            const override = new AbortController();
            const reason = {};
            const r = new Request(url, { signal: c.signal });
            const sources = [r, new Request(r), new Request(r, { signal: undefined }), r.clone()];
            const signals = sources.map(request => request.signal);
            const cleared = new Request(r, { signal: null });
            const replaced = new Request(r, { signal: override.signal });
            if (new Set([c.signal, ...signals]).size !== 5 ||
                signals.some(signal => !(signal instanceof AbortSignal) || signal.aborted)) {
                throw Error("not fresh signals");
            }
            const calls = signals.map(() => 0);
            signals.forEach((signal, i) => signal.addEventListener("abort", () => calls[i]++));
            c.signal.addEventListener("abort", event => event.stopImmediatePropagation());
            c.abort(reason);
            c.abort();
            if (calls.some(count => count !== 1) ||
                signals.some(signal => !signal.aborted || signal.reason !== reason) ||
                cleared.signal?.aborted || replaced.signal.aborted) {
                throw Error("incorrect cancellation");
            }
            override.abort(42);
            if (replaced.signal.reason !== 42) throw Error("override lost");
            const prior = AbortSignal.abort(reason);
            const followed = new Request(url, { signal: prior }).signal;
            if (followed === prior || !followed.aborted || followed.reason !== reason) {
                throw Error("prior abort lost");
            }
            "#,
            "request_signal_following.mjs",
        )
        .unwrap();
}

#[test]
fn request_signal_follows_abort_state_not_public_event_dispatch() {
    Runtime::new()
        .eval_module(
            r#"
            const c = new AbortController();
            const signal = new Request("http://localhost/", { signal: c.signal }).signal;
            const seen = [];
            signal.onabort = () => seen.push("dependent");
            c.signal.dispatchEvent(new Event("abort"));
            if (signal.aborted || seen.length !== 0) throw Error("synthetic abort");
            c.signal.addEventListener("abort", () => {
                if (signal.aborted) seen.push("source");
            });
            c.abort(42);
            if (signal.reason !== 42 || seen.join() !== "source,dependent") {
                throw Error("incorrect abort order");
            }
            "#,
            "request_signal_event_order.mjs",
        )
        .unwrap();
}

#[test]
fn request_signal_with_shadowed_reason_does_not_interrupt_abort() {
    Runtime::new()
        .eval_module(
            r#"
            const controller = new AbortController();
            const first = new Request("http://localhost/", { signal: controller.signal }).signal;
            const sibling = new Request("http://localhost/", { signal: controller.signal }).signal;
            Object.defineProperty(first, "reason", { value: "shadow", writable: false });

            const calls = [0, 0, 0];
            [controller.signal, first, sibling].forEach((signal, i) =>
                signal.addEventListener("abort", () => calls[i]++));
            controller.abort(42);
            controller.abort(84);
            if (calls.some(count => count !== 1) ||
                !first.aborted || first.reason !== "shadow" ||
                !sibling.aborted || sibling.reason !== 42) {
                throw Error("shadowed reason interrupted cancellation");
            }

            let thrown;
            try { first.throwIfAborted(); } catch (reason) { thrown = reason; }
            if (thrown !== 42) throw Error("throwIfAborted ignored the internal reason");
            "#,
            "request_signal_shadowed_reason.mjs",
        )
        .unwrap();
}

#[test]
fn request_signal_keeps_abort_observers_but_releases_unobserved_signals() {
    Runtime::new()
        .eval_module(
            r#"
            const url = "http://localhost/";
            const c = new AbortController();
            const refs = [];
            let calls = 0, baseCalls = 0;
            const callback = () => calls++;
            const baseCallback = () => baseCalls++;
            (() => {
                for (let i = 0; i < 96; i++) {
                    refs.push(new WeakRef(new Request(url, { signal: c.signal }).signal));
                }
                const removed = new Request(url, { signal: c.signal }).signal;
                removed.addEventListener("abort", callback);
                removed.removeEventListener("abort", callback);
                refs.push(new WeakRef(removed));
                const cleared = new Request(url, { signal: c.signal }).signal;
                cleared.onabort = callback;
                cleared.onabort = null;
                refs.push(new WeakRef(cleared));
                const spent = new Request(url, { signal: c.signal }).signal;
                spent.addEventListener("abort", () => {}, { once: true });
                spent.dispatchEvent(new Event("abort"));
                refs.push(new WeakRef(spent));
                const observed = new Request(url, { signal: c.signal }).signal;
                observed.onabort = callback;
                const other = new Request(url, { signal: c.signal }).signal;
                EventTarget.prototype.addEventListener.call(other, "abort", baseCallback);
            })();
            await new Promise((resolve, reject) => {
                setTimeout(() => {
                    Bun.gc(true);
                    const remaining = refs.flatMap((ref, i) => ref.deref() === undefined ? [] : [i]);
                    if (remaining.length !== 0) {
                        reject(Error("unobserved dependents retained: " + remaining));
                        return;
                    }
                    c.abort();
                    if (calls !== 1 || baseCalls !== 1) {
                        reject(Error("expected one call per observer, got " + calls + "/" + baseCalls));
                    } else resolve();
                }, 0);
            });
            "#,
            "request_signal_observer_lifetime.mjs",
        )
        .unwrap();
}

#[test]
fn shadowing_onabort_does_not_interrupt_dependent_callbacks() {
    Runtime::new()
        .eval_module(
            r#"
            const controller = new AbortController();
            const follow = () => new Request("http://localhost/", {signal: controller.signal}).signal;
            const first = follow(), sibling = follow(), seen = [];
            first.onabort = function(event) {
                seen.push(this === first && event.target === first ? "handler" : "wrong target");
            };
            Object.defineProperty(first, "onabort", {get() { throw Error("public getter"); }});
            first.addEventListener("abort", () => seen.push("first"));
            sibling.addEventListener("abort", () => seen.push("sibling"));
            controller.signal.addEventListener("abort", () => seen.push("source"));
            controller.abort(42);
            controller.abort(84);
            if (seen.sort().join() !== "first,handler,sibling,source" || sibling.reason !== 42) {
                throw Error("incomplete abort: " + seen);
            }
            "#,
            "request_signal_shadowed_handler.mjs",
        )
        .unwrap();
}

#[test]
fn onabort_is_a_target_listener_not_a_cancellation_request() {
    Runtime::new()
        .eval_module(
            r#"
            const controller = new AbortController();
            const signal = new Request("http://localhost/", {signal: controller.signal}).signal;
            const seen = [];
            signal.addEventListener("abort", () => seen.push("before"));
            signal.onabort = () => seen.push("old");
            signal.addEventListener("abort", () => seen.push("after"));
            signal.onabort = function(event) {
                seen.push(this === signal && event.target === signal ? "replacement" : "wrong target");
            };
            signal.dispatchEvent(new Event("abort"));
            if (seen.join() !== "before,replacement,after" || controller.signal.aborted || signal.aborted) {
                throw Error("unexpected synthetic dispatch: " + seen);
            }
            seen.length = 0;
            signal.onabort = null;
            controller.abort();
            if (seen.join() !== "before,after") throw Error("handler not cleared: " + seen);
            "#,
            "request_signal_handler_dispatch.mjs",
        )
        .unwrap();
}

#[test]
fn internal_abort_dispatch_ignores_instance_dispatch_event() {
    Runtime::new()
        .eval_module(
            r#"
            for (const shadowSource of [false, true]) {
                const c = new AbortController();
                const follow = () => new Request("http://localhost/", { signal: c.signal }).signal;
                const first = follow(), sibling = follow(), seen = [];
                Object.defineProperty(shadowSource ? c.signal : first, "dispatchEvent", {
                    get() { throw Error("internal abort read public dispatchEvent"); }
                });
                for (const signal of [c.signal, first, sibling]) {
                    signal.addEventListener("abort", event => seen.push(event.target));
                }
                c.abort(42);
                c.abort(84);
                if (seen.length !== 3 || seen[0] !== c.signal || seen[1] !== first ||
                    seen[2] !== sibling || sibling.reason !== 42) {
                    throw Error("incorrect abort delivery");
                }
            }
            "#,
            "request_signal_internal_dispatch.mjs",
        )
        .unwrap();
}

#[test]
fn abort_dispatch_removes_once_listeners_without_calling_public_remove() {
    Runtime::new()
        .eval_module(
            r#"
            const c = new AbortController();
            const follow = () => new Request("http://localhost/", { signal: c.signal }).signal;
            const first = follow(), sibling = follow();
            let sourceHits = 0, firstHits = 0, siblingHits = 0, synthetic = 0;
            c.signal.addEventListener("abort", () => sourceHits++, { once: true });
            first.addEventListener("abort", () => firstHits++, { once: true });
            Object.defineProperty(first, "removeEventListener", {
                get() { throw Error("dispatch read public removeEventListener"); }
            });
            sibling.addEventListener("abort", () => siblingHits++);
            c.abort(42);
            c.abort(84);
            if (sourceHits !== 1 || firstHits !== 1 || siblingHits !== 1 || sibling.reason !== 42) {
                throw Error("incorrect abort delivery");
            }
            first.addEventListener("abort", () => synthetic++);
            first.dispatchEvent(new Event("abort"));
            if (firstHits !== 1 || synthetic !== 1 || siblingHits !== 1) {
                throw Error("incorrect synthetic delivery");
            }
            "#,
            "abort_once_internal_removal.mjs",
        )
        .unwrap();
}
