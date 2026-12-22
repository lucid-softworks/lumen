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
            let calls = 0;
            const callback = () => calls++;
            (() => {
                for (let i = 0; i < 96; i++) {
                    refs.push(new WeakRef(new Request(url, { signal: c.signal }).signal));
                }
                const removed = new Request(url, { signal: c.signal }).signal;
                removed.addEventListener("abort", callback);
                removed.removeEventListener("abort", callback);
                refs.push(new WeakRef(removed));
                const observed = new Request(url, { signal: c.signal }).signal;
                observed.onabort = callback;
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
                    if (calls !== 1) reject(Error("observed dependent was collected"));
                    else resolve();
                }, 0);
            });
            "#,
            "request_signal_observer_lifetime.mjs",
        )
        .unwrap();
}
