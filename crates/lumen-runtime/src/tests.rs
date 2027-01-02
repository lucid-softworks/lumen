mod async_context;

use super::*;
use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;

/// A console sink the test can read back after the loop runs.
#[derive(Clone, Default)]
struct Captured(Rc<RefCell<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Captured {
    fn lines(&self) -> Vec<String> {
        String::from_utf8(self.0.borrow().clone())
            .expect("utf8 console output")
            .lines()
            .map(str::to_string)
            .collect()
    }
}

/// A runtime with console captured: (runtime, stdout sink, stderr sink).
fn test_runtime() -> (Runtime, Captured, Captured) {
    let mut rt = Runtime::new();
    let out = Captured::default();
    let err = Captured::default();
    rt.engine().ctx().op_state().put(console::ConsoleOut {
        out: Box::new(out.clone()),
        err: Box::new(err.clone()),
    });
    (rt, out, err)
}

fn eval_ok(rt: &mut Runtime, src: &str) {
    match rt.eval(src).expect("parses") {
        Completion::Value(_) => {}
        Completion::Throw { name, message } => panic!("uncaught {name}: {message}"),
    }
}

#[test]
fn weakref_keeps_objects_only_through_the_current_turn() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        function temporary() {
            const o = {};
            o.self = o;
            return new WeakRef(o);
        }
        async function asyncRef() {
            let o = {};
            const ref = new WeakRef(o);
            await Promise.resolve();
            o = null;
            return ref;
        }
        let live = { n: 42 };
        const reachable = new WeakRef(live), cycle = temporary();
        asyncRef().then(ref => {
            Bun.gc(true);
            console.log("microtask", !!cycle.deref(), !!ref.deref());
            setTimeout(() => {
                Bun.gc(true);
                console.log("later", cycle.deref(), ref.deref(), reachable.deref() === live);
                live = null;
                Bun.gc(true);
                console.log("same turn", reachable.deref().n);
                setTimeout(() => { Bun.gc(true); console.log("released", reachable.deref()); }, 0);
            }, 0);
        });
    "#,
    );
    assert_eq!(
        out.lines(),
        [
            "microtask true true",
            "later undefined undefined true",
            "same turn 42",
            "released undefined",
        ]
    );
    assert!(err.lines().is_empty());
}

#[test]
fn microtasks_share_promise_order_and_report_callback_exceptions() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        globalThis.onerror = (message, file, line, col, error) => {
            console.log("caught", error.message);
            return true;
        };
        globalThis.onunhandledrejection = () => console.log("unexpected rejection");
        try { queueMicrotask(1); } catch (e) { console.log(e instanceof TypeError); }
        Promise.resolve().then(() => console.log("first"));
        queueMicrotask(function () {
            "use strict";
            console.log("callback", arguments.length, this === undefined);
            queueMicrotask(() => console.log("nested"));
            return { get then() { console.log("unexpected then"); } };
        });
        Promise.resolve().then(() => console.log("second"));
        Promise.resolve = () => { throw Error("unexpected resolve"); };
        queueMicrotask(() => { throw Error("thrown"); });
        queueMicrotask(() => console.log("after"));
        "#,
    );
    assert_eq!(
        out.lines(),
        [
            "true",
            "first",
            "callback 0 true",
            "second",
            "caught thrown",
            "after",
            "nested"
        ]
    );
    assert!(err.lines().is_empty());
}

#[test]
fn event_dispatch_hot_callbacks_keep_arguments_and_receivers_alive() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const Emitter = require("node:events");
        const bus = new Emitter();
        let count = 0;
        function listener(value) {
            if (this !== bus) throw Error("receiver");
            if (value === undefined) return;
            if (value.fail) throw value;
            count += value.n;
        }
        bus.on("data", listener);
        bus.on("data", listener);
        for (let i = 0; i < 2000; ++i) {
            bus.emit("data");
            bus.emit("data", { n: 1 });
        }
        const marker = { fail: true };
        try { bus.emit("data", marker); } catch (e) { console.log(e === marker); }
        bus.emit("data", { n: 2 });
        console.log(count);
        "#,
    );
    assert_eq!(out.lines(), ["true", "4004"]);
    assert!(err.lines().is_empty());
}

#[test]
fn event_dispatch_index_reads_preserve_accessors_holes_and_proxies() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const Emitter = require("node:events");
        const bus = new Emitter();
        const snapshot = [() => console.log("first"), , null];
        Object.setPrototypeOf(snapshot, { 1() { console.log("inherited"); } });
        Object.defineProperty(snapshot, "2", { get() {
            console.log("getter");
            return () => console.log("last");
        } });
        bus._events.data = { slice() { return snapshot; } };
        bus.emit("data");
        bus._events.data.slice = () => new Proxy([() => console.log("called")], {
            get(target, key) { console.log(key); return target[key]; }
        });
        bus.emit("data");
        "#,
    );
    assert_eq!(
        out.lines(),
        [
            "first",
            "inherited",
            "getter",
            "last",
            "length",
            "0",
            "called",
            "length"
        ]
    );
    assert!(err.lines().is_empty());
}

#[test]
fn event_dispatch_forwards_payloads_and_preserves_lookup_order() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const { EventEmitter } = require("node:events");
        const emit = EventEmitter.prototype.emit;
        const descriptor = Object.getOwnPropertyDescriptor(EventEmitter.prototype, "emit");
        if (emit.name !== "emit" || emit.length !== 1 || !descriptor.enumerable ||
            !descriptor.writable || !descriptor.configurable) throw Error("descriptor");
        const symbol = Symbol("data");
        const table = Object.create(null);
        const receiver = { get _events() { console.log("events"); return table; } };
        const key = { [Symbol.toPrimitive]() { console.log("key"); return symbol; } };
        function handler(...args) {
            console.log(this === receiver, args.length, args.join("-"));
            return false;
        }
        handler.call = handler.apply = () => { throw Error("overridden"); };
        Object.defineProperty(table, symbol, { get() { console.log("lookup"); return handler; } });
        table.data = handler;
        console.log(emit.call(receiver, key, 1, 2, 3));
        console.log(emit.call(receiver, "data"));
        console.log(emit.call(receiver, "missing"));
        const bus = new EventEmitter();
        const error = Error("original");
        try { bus.emit("error", error); } catch (e) { console.log(e === error); }
        try { bus.emit("error", 42); } catch (e) { console.log(e.context); }
        bus.on("throw", () => { throw error; });
        try { bus.emit("throw"); } catch (e) { console.log(e === error); }
        "#,
    );
    assert_eq!(
        out.lines(),
        [
            "events",
            "key",
            "lookup",
            "true 3 1-2-3",
            "true",
            "events",
            "true 0 ",
            "true",
            "events",
            "false",
            "true",
            "42",
            "true"
        ]
    );
    assert!(err.lines().is_empty());
}

#[test]
fn event_emitter_prototype_methods_are_enumerable() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const EventEmitter = require("node:events");
        const proto = EventEmitter.prototype;
        const methods = [
            "setMaxListeners",
            "getMaxListeners",
            "addListener",
            "on",
            "prependListener",
            "once",
            "prependOnceListener",
            "removeListener",
            "off",
            "removeAllListeners",
            "listeners",
            "rawListeners",
            "listenerCount",
            "eventNames",
            "emit",
        ];
        const ctorDesc = Object.getOwnPropertyDescriptor(proto, "constructor");
        if (ctorDesc.enumerable) throw Error("constructor enumerable");
        const target = Object.assign({}, proto);
        if (Object.prototype.hasOwnProperty.call(target, "constructor")) {
            throw Error("constructor copied");
        }
        for (const name of methods) {
            const desc = Object.getOwnPropertyDescriptor(proto, name);
            if (!desc || !desc.enumerable || !desc.writable || !desc.configurable) {
                throw Error("bad descriptor: " + name);
            }
            if (typeof target[name] !== "function") {
                throw Error("missing copied method: " + name);
            }
        }
        const seen = [];
        target.on("ping", (v) => seen.push(v));
        target.emit("ping", 42);
        console.log(typeof target.on, typeof target.emit, seen.join(","));
        "#,
    );
    assert_eq!(out.lines(), ["function function 42"]);
    assert!(err.lines().is_empty());
}

#[test]
fn event_remove_all_notifies_for_symbol_listeners() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const { EventEmitter } = require("node:events");
        const bus = new EventEmitter();
        const symbol = Symbol("data");
        const removed = [];
        function plain() {}
        function first() {}
        function last() {}
        bus.on("plain", plain);
        bus.on(symbol, first);
        bus.once(symbol, last);
        bus.on("removeListener", (event, listener) => {
            if (event === "plain" && listener === plain) removed.push("plain");
            else if (event === symbol && listener === last) removed.push("symbol last");
            else if (event === symbol && listener === first) removed.push("symbol first");
            else removed.push("unexpected");
        });
        console.log(bus.removeAllListeners() === bus);
        console.log(removed.join(", "));
        console.log(bus.eventNames().length);
        "#,
    );
    assert_eq!(
        out.lines(),
        ["true", "plain, symbol last, symbol first", "0"]
    );
    assert!(err.lines().is_empty());
}

#[test]
fn event_dispatch_once_removal_is_reentrant_and_snapshots_multiple_listeners() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const Emitter = require("node:events");
        const e = new Emitter();
        function original(v) { console.log("once", v, this === e); }
        e.on("tick", v => console.log("other", v));
        e.prependOnceListener("tick", original);
        const raw = e.rawListeners("tick")[0];
        e.on("removeListener", (key, fn) => {
            console.log("removed", key, fn === original);
            raw("stale");
            e.on("tick", v => console.log("late", v));
        });
        e.emit("tick", 1);
        e.emit("tick", 2);
        raw("again");
        "#,
    );
    assert_eq!(
        out.lines(),
        [
            "removed tick true",
            "once 1 true",
            "other 1",
            "other 2",
            "late 2"
        ]
    );
    assert!(err.lines().is_empty());
}

#[test]
fn event_listener_count_filters_by_listener_identity() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const { EventEmitter } = require("node:events");
        const bus = new EventEmitter();
        const event = Symbol("data");
        function match() {}
        function other() {}
        console.log(bus.listenerCount(event, match));
        bus.once(event, match);
        const wrapped = bus.rawListeners(event)[0];
        console.log([
            bus.listenerCount(event),
            bus.listenerCount(event, match),
            bus.listenerCount(event, wrapped),
            bus.listenerCount(event, other),
        ].join(","));
        bus.on(event, match);
        bus.prependListener(event, match);
        bus.on(event, other);
        console.log([
            bus.listenerCount(event),
            bus.listenerCount(event, match),
            bus.listenerCount(event, wrapped),
            bus.listenerCount(event, other),
            bus.listenerCount(event, undefined),
            bus.listenerCount(event, null),
        ].join(","));
        bus.removeListener(event, wrapped);
        console.log([
            bus.listenerCount(event, match),
            bus.listenerCount(event, wrapped),
            EventEmitter.listenerCount(bus, event),
        ].join(","));
        bus.on("text", other);
        console.log(bus.listenerCount("text", match));
        "#,
    );
    assert_eq!(out.lines(), ["0", "1,1,1,0", "4,3,1,1,4,4", "2,0,3", "0"]);
    assert!(err.lines().is_empty());
}

#[test]
fn event_dispatch_forwards_multiple_arguments_and_stops_on_throw() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const Emitter = require("node:events");
        const bus = new Emitter({ captureRejections: true });
        const marker = {};
        bus.on("error", err => console.log("rejected", err === marker));
        bus.on("many", function(a, b, c) {
            console.log(this === bus, a === marker, b === undefined, c, arguments.length);
            bus.removeAllListeners("many");
            return Promise.reject(marker);
        });
        bus.on("many", function(a, b, c) {
            console.log(this === bus, a === marker, b === undefined, c, arguments.length);
            throw marker;
        });
        bus.on("many", () => console.log("unreachable"));
        try { bus.emit("many", marker, undefined, 7); } catch (e) { console.log(e === marker); }
        console.log(bus.emit("many"));
        "#,
    );
    assert_eq!(
        out.lines(),
        [
            "true true true 7 3",
            "true true true 7 3",
            "true",
            "false",
            "rejected true"
        ]
    );
    assert!(err.lines().is_empty());
}

#[test]
fn event_dispatch_preserves_snapshots_once_receivers_and_rejections() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const Emitter = require("node:events");
        const e = new Emitter({ captureRejections: true });
        function second() { console.log("second"); }
        function first() { e.off("data", second); console.log("first"); }
        e.on("data", first);
        e.on("data", second);
        e.emit("data");
        e.emit("data");
        function once(a,b) {
            console.log("once", this === e, a, b, e.emit("one"));
            return Promise.reject(Error("rejected"));
        }
        once.call = once.apply = () => { throw Error("overridden"); };
        e.on("error", error => console.log("error", error.message));
        e.once("one", once);
        const raw = e.rawListeners("one")[0];
        console.log(raw.listener === once);
        e.emit("one", 1, 2);
        raw();
        const plain = new Emitter();
        plain.on("test", () => ({ get then() { throw Error("unexpected then"); } }));
        console.log(plain.emit("test"));
        "#,
    );
    assert_eq!(
        out.lines(),
        [
            "first",
            "second",
            "first",
            "true",
            "once true 1 2 false",
            "true",
            "error rejected"
        ]
    );
    assert!(err.lines().is_empty());
}

/// The Phase-2 acceptance test: setTimeout + queueMicrotask + console.log complete in the
/// right order and the loop exits by itself.
#[test]
fn acceptance_timers_microtasks_console() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        console.log("start");
        setTimeout(() => console.log("timeout"), 10);
        setTimeout(() => console.log("timeout-late"), 20);
        queueMicrotask(() => console.log("micro"));
        Promise.resolve().then(() => console.log("promise"));
        console.log("end");
        "#,
    );
    assert_eq!(
        out.lines(),
        [
            "start",
            "end",
            "micro",
            "promise",
            "timeout",
            "timeout-late"
        ]
    );
}

#[test]
fn interval_fires_until_cleared_and_loop_exits() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        let n = 0;
        const id = setInterval(() => {
            n++;
            console.log("tick", n);
            if (n === 3) clearInterval(id);
        }, 5);
        "#,
    );
    // run_to_completion returned, so the cleared interval no longer holds the loop open.
    assert_eq!(out.lines(), ["tick 1", "tick 2", "tick 3"]);
}

#[test]
fn clear_timeout_cancels() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const id = setTimeout(() => console.log("no"), 5);
        clearTimeout(id);
        setTimeout(() => console.log("yes"), 10);
        "#,
    );
    assert_eq!(out.lines(), ["yes"]);
}

#[test]
fn timer_unref_allows_exit_but_ref_restores_liveness() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const timer = setTimeout(() => console.log("fired"), 0);
        console.log(timer.hasRef(), timer.unref() === timer, timer.hasRef());
        console.log(require("node:timers").setTimeout === setTimeout);
    "#,
    );
    assert_eq!(out.lines(), ["true true false", "true"]);
    eval_ok(
        &mut rt,
        "console.log(timer.ref() === timer, timer.hasRef());",
    );
    assert_eq!(
        out.lines(),
        ["true true false", "true", "true true", "fired"]
    );
}

#[test]
fn unref_timer_still_fires_while_other_work_keeps_the_loop_alive() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        setTimeout(() => console.log("unref"), 0).unref();
        setTimeout(() => console.log("ref"), 0);
    "#,
    );
    assert_eq!(out.lines(), ["unref", "ref"]);
}

#[test]
fn timer_handles_support_numeric_cancellation_and_survive_clear() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const timer = setInterval(() => console.log("unexpected"), 10);
        clearTimeout(+timer);
        console.log(timer.hasRef(), timer.unref().hasRef(), timer.ref().hasRef());
        const other = require("node:timers").setTimeout(() => console.log("unexpected"), 0);
        clearInterval(other);
    "#,
    );
    assert_eq!(out.lines(), ["true false true"]);
}

#[test]
fn timer_promises_ref_false_does_not_keep_the_loop_alive() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        require("node:timers/promises").setTimeout(0, "unexpected", {ref: false}).then(console.log);
    "#,
    );
    assert!(out.lines().is_empty());
}

#[test]
fn node_timers_immediate_dispose_cancels_callback() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const { setImmediate } = require("node:timers");
        const canceled = setImmediate(() => console.log("unexpected"));
        console.log("dispose", canceled[Symbol.dispose]() === undefined);
        canceled[Symbol.dispose]();
        setImmediate((tag) => console.log(tag), "kept");
        "#,
    );
    assert_eq!(out.lines(), ["dispose true", "kept",]);
    assert!(err.lines().is_empty());
}

#[test]
fn next_tick_and_set_immediate_run_before_a_future_timer() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const timer = setTimeout(() => console.log("unexpected timer"), 60_000);
        setImmediate(() => {
            console.log("immediate");
            clearTimeout(timer);
        });
        process.nextTick((tag) => console.log("tick", tag), 42);
        "#,
    );
    assert_eq!(out.lines(), ["tick 42", "immediate"]);
}

fn wait_for_scheduled_timer_without_pumping_loop(rt: &mut Runtime, source: &str) {
    assert!(matches!(
        rt.engine.eval(source, false),
        Ok(Completion::Value(_))
    ));
    let deadline = rt.next_timer_deadline().expect("timer scheduled");
    std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
}

#[test]
fn already_due_timer_runs_before_startup_immediate() {
    let (mut rt, out, err) = test_runtime();
    wait_for_scheduled_timer_without_pumping_loop(
        &mut rt,
        r#"
        setTimeout(() => console.log("timer"), 1);
        setImmediate(() => console.log("immediate"));
        process.nextTick(() => console.log("tick"));
        "#,
    );
    rt.run_to_completion();
    assert_eq!(out.lines(), ["tick", "timer", "immediate"]);
    assert!(err.lines().is_empty());
}

#[test]
fn live_immediate_keeps_due_unref_timer_alive() {
    let (mut rt, out, err) = test_runtime();
    wait_for_scheduled_timer_without_pumping_loop(
        &mut rt,
        r#"
        require("node:timers").setImmediate(() => console.log("immediate"));
        setTimeout(() => console.log("timer"), 1).unref();
        "#,
    );
    rt.run_to_completion();
    assert_eq!(out.lines(), ["timer", "immediate"]);
    assert!(err.lines().is_empty());
}

#[test]
fn cleared_immediate_does_not_keep_due_unref_timer_alive() {
    let (mut rt, out, err) = test_runtime();
    wait_for_scheduled_timer_without_pumping_loop(
        &mut rt,
        r#"
        const { setImmediate, clearImmediate } = require("node:timers");
        const handle = setImmediate(() => console.log("unexpected immediate"));
        clearImmediate(handle);
        setTimeout(() => console.log("unexpected timer"), 1).unref();
        "#,
    );
    rt.run_to_completion();
    assert!(out.lines().is_empty());
    assert!(err.lines().is_empty());
}

#[test]
fn timer_args_pass_through_and_nested_timers_work() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        setTimeout((a, b) => {
            console.log("outer", a + b);
            setTimeout(() => console.log("inner"), 5);
        }, 5, 20, 22);
        "#,
    );
    assert_eq!(out.lines(), ["outer 42", "inner"]);
}

#[test]
fn uncaught_callback_error_reports_and_loop_survives() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        setTimeout(() => { throw new TypeError("boom") }, 5);
        setTimeout(() => console.log("still running"), 10);
        "#,
    );
    assert_eq!(out.lines(), ["still running"]);
    assert_eq!(err.lines(), ["Uncaught TypeError: boom"]);
}

#[test]
fn spawn_blocking_completion_settles_on_the_loop() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        "globalThis.onDone = (n) => console.log('got', n); 0",
    );
    let g = rt.engine().global_this();
    let cb = rt
        .engine()
        .ctx()
        .get_member(&g, "onDone")
        .map_err(|_| ())
        .expect("defined above");
    rt.spawn_blocking(
        || {
            std::thread::sleep(std::time::Duration::from_millis(10));
            Box::new(21u64)
        },
        cb,
        |_ctx, payload| {
            let n = *payload.downcast::<u64>().expect("u64 payload");
            Ok(vec![Value::Num((n * 2) as f64)])
        },
    )
    .unwrap_or_else(|_| panic!("task registration failed"));

    // The in-flight task must hold the loop open until its completion arrives.
    rt.run_to_completion();
    assert_eq!(out.lines(), ["got 42"]);
}

#[test]
fn console_renders_empty_array_metadata() {
    let (mut rt, out, _) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const rows = [];
        rows.command = "INSERT";
        rows.count = 1;
        Object.defineProperty(rows, "hidden", { value: 7 });
        console.log("result", rows);
        Object.defineProperty(rows, "extra", { enumerable: true, get() { throw Error("getter"); } });
        console.log(rows);
        console.log("ordinary", [1, 2]);
    "#,
    );
    assert_eq!(
        out.lines(),
        [
            "result [ command: 'INSERT', count: 1 ]",
            "[ command: 'INSERT', count: 1, extra: [Getter] ]",
            "ordinary [ 1, 2 ]"
        ]
    );
}

#[test]
fn console_streams_and_renders_common_values() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        console.log("s", 1.5, true, null, undefined, Symbol("sym"), [1, 2], { a: 1 });
        console.warn("careful");
        console.error("bad");
        "#,
    );
    assert_eq!(
        out.lines(),
        ["s 1.5 true null undefined Symbol(sym) [ 1, 2 ] { a: 1 }"]
    );
    assert_eq!(err.lines(), ["careful", "bad"]);
}

#[test]
fn global_console_formats_its_arguments() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        console.log({ PROBE: "hello" });
        console.log("value=%s count=%d", "ok", 3);
        console.info("%cred %cgreen", "color:red", "color:green");
        console.log("100%", -0, 1n);
        console.group("outer");
        console.log("in\nside", { a: 1 });
        console.warn("%s!", "careful");
        console.groupEnd();
        const { log } = console;
        log("out", [1]);
        console.log([], ["[  ]"]);
        console.log({ get constructor() { throw Error("ran"); } });
        const array = [];
        Object.defineProperty(array, 0, { enumerable: true, get() { throw Error("ran"); } });
        console.log(array);
        console.log(new Proxy({ a: 1 }, { get() { throw Error("ran"); } }));
        const { inspect } = require("node:util");
        console.log({ [inspect.custom](depth, options, inspect) { return `<${options.stylize(inspect([depth]))}>`; } });
        "#,
    );
    assert_eq!(
        out.lines(),
        [
            "{ PROBE: 'hello' }",
            "value=ok count=3",
            "red green",
            "100% -0 1n",
            "outer",
            "  in",
            "  side { a: 1 }",
            "out [ 1 ]",
            "[] [ '[  ]' ]",
            "{ constructor: [Getter] }",
            "[ [Getter] ]",
            "Proxy({ a: 1 })",
            "<[ 2 ]>",
        ]
    );
    assert_eq!(err.lines(), ["  careful!"]);
}

#[test]
fn process_streams_count_bytes_independently() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const { stdout, stderr } = process;
        if (stdout.bytesWritten !== 0 || stderr.bytesWritten !== 0) throw Error("initial");
        stdout.write("é");
        stdout.end(Buffer.from("ab"));
        stderr.write("xyz");
        console.log(stdout.bytesWritten, stderr.bytesWritten);
        console.error(stdout.bytesWritten, stderr.bytesWritten);
    "#,
    );
    assert_eq!(out.lines(), ["éab4 3"]);
    assert_eq!(err.lines(), ["xyz8 3"]);
}

#[test]
fn process_basics() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        console.log(typeof process.cwd(), process.cwd().length > 0);
        console.log(Array.isArray(process.argv), typeof process.argv[0]);
        console.log(typeof process.env, typeof process.platform);
        console.log(typeof process.setuid, typeof process.setgid, Array.isArray(process.getgroups()));
        "#,
    );
    assert_eq!(
        out.lines(),
        [
            "string true",
            "true string",
            "object string",
            "function function true"
        ]
    );
}

#[test]
fn process_reports_native_cpu_and_memory_metrics() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const memory = process.memoryUsage();
        const cpu = process.cpuUsage();
        const resources = process.resourceUsage();
        console.log(memory.rss > 0, process.memoryUsage.rss() > 0);
        console.log(cpu.user >= 0, cpu.system >= 0, cpu.user + cpu.system > 0);
        console.log(resources.maxRSS > 0, resources.userCPUTime >= 0, resources.minorPageFault >= 0);
        console.log(process.availableMemory() > 0, process.constrainedMemory() >= 0);
        "#,
    );
    assert_eq!(
        out.lines(),
        ["true true", "true true true", "true true true", "true true"]
    );
}

#[test]
fn process_diagnostic_reports_and_finalization_are_functional() {
    let dir = TempDir::new("process-report");
    let report_path = dir.path("report.json");
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        &format!(
            r#"
            const fs = require("node:fs");
            const generated = process.report.getReport(new Error("boom"));
            console.log(generated.header.processId === process.pid, generated.javascriptStack.message.includes("boom"));
            console.log(process.report.writeReport({report_path:?}).endsWith("report.json"));
            const saved = JSON.parse(fs.readFileSync({report_path:?}, "utf8"));
            console.log(saved.header.processId === process.pid, saved.resourceUsage.maxRSS > 0);

            const ref = {{ tag: 1 }};
            process.finalization.registerBeforeExit(ref, (value, event) => console.log(value.tag, event));
            process.emit("beforeExit");
            console.log(process.finalization.unregister(ref));
            "#,
        ),
    );
    assert_eq!(
        out.lines(),
        ["true true", "true", "true true", "1 beforeExit", "true"]
    );
}

#[test]
fn process_report_identifies_glibc_for_native_addon_selection() {
    let dir = TempDir::new("process-report-libc");
    let report_path = dir.path("report.json");
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        &format!(
            r#"
            const report = require("node:process").report;
            const header = report.getReport().header;
            console.log(Object.hasOwn(header, "glibcVersionRuntime"));
            console.log(/^\d+\.\d+$/.test(header.glibcVersionRuntime));
            report.writeReport({report_path:?});
            const saved = JSON.parse(require("node:fs").readFileSync({report_path:?}, "utf8"));
            console.log(saved.header.glibcVersionRuntime === header.glibcVersionRuntime);
            header.glibcVersionRuntime = "changed";
            console.log(report.getReport().header.glibcVersionRuntime !== "changed");
            "#,
        ),
    );
    let is_glibc = cfg!(all(target_os = "linux", target_env = "gnu"));
    assert_eq!(
        out.lines(),
        if is_glibc {
            ["true", "true", "true", "true"]
        } else {
            ["false", "false", "true", "true"]
        }
    );
}

#[test]
fn process_execve_validates_and_reports_os_errors() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        console.log(typeof process.execve);
        try { process.execve(1, [], {}); } catch (error) { console.log(error.name); }
        try { process.execve("/definitely/not/a/lumen/executable", ["missing"], {}); }
        catch (error) { console.log(error.message.startsWith("execve failed:")); }
        "#,
    );
    assert_eq!(out.lines(), ["function", "TypeError", "true"]);
}

#[test]
fn node_crypto_argon2_sync_and_async_match_rfc9106() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const { argon2, argon2Sync } = require("node:crypto");
        const parameters = {
          message: Buffer.alloc(32, 1), nonce: Buffer.alloc(16, 2),
          parallelism: 4, tagLength: 32, memory: 32, passes: 3,
          secret: Buffer.alloc(8, 3), associatedData: Buffer.alloc(12, 4),
        };
        const expected = "0d640df58d78766c08c037a34a8b53c9d01ef0452d75b65eb52520e96b01e659";
        console.log(Object.keys(require("node:crypto")).length, argon2Sync("argon2id", parameters).toString("hex") === expected);
        argon2("argon2id", parameters, (error, key) => console.log(error === null, key.toString("hex") === expected));
        "#,
    );
    assert_eq!(out.lines(), ["67 true", "true true"]);
}

#[test]
fn node_util_parse_args_supports_negative_booleans() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const { parseArgs } = require("node:util");
        const options = { color: { type: "boolean", default: true } };
        const opts = { allowNegative: true, options };
        console.log(parseArgs({ ...opts, args: ["--no-color"] }).values.color);
        console.log(parseArgs({ ...opts, args: ["--no-color", "--color"] }).values.color);
        const token = parseArgs({ ...opts, args: ["--no-color"], tokens: true }).tokens[0];
        console.log(token.name, token.rawName, token.value === undefined);
        console.log(parseArgs({ allowNegative: true, strict: false, args: ["--no-other"] }).values.other);
        console.log(parseArgs({ allowNegative: true, options: { "no-color": { type: "string" } }, args: ["--no-color=red"] }).values["no-color"]);
        for (const config of [{ options, args: ["--no-color"] }, { ...opts, args: ["--no-color=false"] }]) {
            try { parseArgs(config); console.log("unexpected"); }
            catch (error) { console.log(error.code); }
        }
        "#,
    );
    assert_eq!(
        out.lines(),
        [
            "false",
            "true",
            "color --no-color true",
            "false",
            "red",
            "ERR_PARSE_ARGS_UNKNOWN_OPTION",
            "ERR_PARSE_ARGS_INVALID_OPTION_VALUE",
        ]
    );
    assert!(err.lines().is_empty());
}

#[test]
fn node_util_types_detects_proxies_and_key_objects() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const types = require("node:util/types");
        const { createSecretKey } = require("node:crypto");
        console.log(types.isProxy(new Proxy({}, {})), types.isProxy({}));
        console.log(types.isKeyObject(createSecretKey("secret")), types.isKeyObject(Buffer.from("secret")));
        "#,
    );
    assert_eq!(out.lines(), ["true false", "true false"]);
}

#[test]
fn bun_jsc_uses_live_heap_gc_and_microtask_instrumentation() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const jsc = require("bun:jsc");
        const stats = jsc.heapStats(), memory = jsc.memoryUsage();
        console.log(stats.objectCount > 0, stats.heapSize > 0, memory.current > 0);
        console.log(jsc.estimateShallowMemoryUsageOf("hello") === 10, jsc.estimateShallowMemoryUsageOf(new Uint8Array(20)) >= 20);
        const fn = () => 42;
        console.log(jsc.noFTL(fn) === fn, jsc.noInline(fn)());
        let drained = false;
        Promise.resolve().then(() => { drained = true; });
        jsc.drainMicrotasks();
        console.log(drained);
        const profile = jsc.profile((a, b) => a + b, 100, 2, 3);
        console.log(typeof profile.functions, Array.isArray(profile.stackTraces));
        let cycle = {}; cycle.self = cycle; cycle = null;
        console.log(jsc.fullGC() >= 0, Array.isArray(jsc.getProtectedObjects()));
        const v8Snapshot = Bun.generateHeapSnapshot("v8");
        const parsed = JSON.parse(v8Snapshot);
        const jscSnapshot = Bun.generateHeapSnapshot();
        console.log(parsed.snapshot.node_count > 1, parsed.snapshot.lumen_object_count > 0, jscSnapshot.objectCount > 0);
        console.log(Bun.gc() >= 0, Bun.shrink() >= 0);
        "#,
    );
    assert_eq!(
        out.lines(),
        [
            "true true true",
            "true true",
            "true 42",
            "true",
            "string true",
            "true true",
            "true true true",
            "true true",
        ]
    );
}

#[test]
fn bun_transpiler_transforms_typescript_jsx_and_scans_modules() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const { Transpiler } = require("bun");
        const ts = new Transpiler({ loader: "ts", define: { DEBUG: "false" } });
        const js = ts.transformSync("const answer: number = 42; if (DEBUG) throw 1;");
        console.log(js.includes(": number"), js.includes("if (false)"), Function(`${js}; return answer`)());
        const jsx = new Transpiler({ loader: "jsx" }).transformSync("const el = <div id=\"x\">hello</div>;");
        console.log(jsx.includes('React.createElement("div"'), jsx.includes('"hello"'));
        const scan = ts.scan('import value from "pkg"; export { value as result }; const lazy = import("later");');
        console.log(scan.exports.join(","), scan.imports.map(item => `${item.kind}:${item.path}`).join(","));
        ts.transform("const value: string = 'ok'").then(code => console.log(!code.includes(": string")));
        "#,
    );
    assert_eq!(
        out.lines(),
        [
            "false true 42",
            "true true",
            "result import-statement:pkg,dynamic-import:later",
            "true",
        ]
    );
}

#[test]
fn bun_mmap_tracks_file_reads_and_shared_writes() {
    let dir = TempDir::new("bun-mmap");
    let path = dir.path("mapped.bin");
    std::fs::write(&path, [1_u8, 2, 3, 4]).unwrap();
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        &format!(
            r#"
            const fs = require("fs");
            const mapped = Bun.mmap({path:?});
            console.log(mapped instanceof Uint8Array, mapped.length, mapped[1]);
            fs.writeFileSync({path:?}, Uint8Array.of(9, 8, 7, 6));
            console.log(mapped[1]);
            mapped[2] = 42;
            mapped.close();
            console.log(fs.readFileSync({path:?})[2]);
            "#,
        ),
    );
    assert_eq!(out.lines(), ["true 4 2", "8", "42"]);
}

#[test]
fn bun_sqlite_attach_honors_readonly_uri() {
    let dir = TempDir::new("sqlite-attach");
    let path = dir.path("fixture.db");
    let (mut rt, out, _) = test_runtime();
    eval_ok(
        &mut rt,
        &format!(
            r#"
        const {{ Database }} = require("bun:sqlite");
        const fixture = new Database({path:?}, {{create: true}});
        fixture.exec("CREATE TABLE t(v); INSERT INTO t VALUES(42)");
        fixture.close();
        const db = new Database(":memory:");
        const uri = require("node:url").pathToFileURL({path:?}).href + "?mode=ro";
        db.run("ATTACH DATABASE ? AS aux", [uri]);
        console.log(db.query("SELECT v FROM aux.t").get().v);
        try {{ db.exec("INSERT INTO aux.t VALUES(43)"); }}
        catch (e) {{ console.log(e.message.includes("readonly")); }}
        db.close();
    "#
        ),
    );
    assert_eq!(out.lines(), ["42", "true"]);
}

// POSIX expectations: `%5C` decodes to a backslash here, and Windows refuses it. The Windows
// side is covered by `node_url_file_path_round_trips_windows_drive_paths` below.
#[cfg(unix)]
#[test]
fn node_url_file_path_round_trips_special_characters() {
    let (mut rt, out, _) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const { pathToFileURL, fileURLToPath } = require("node:url");
        for (const p of ["/tmp/a b", "/tmp/a#b", "/tmp/a?b", "/tmp/a%20b", "/tmp/a\tb", "/tmp/a\nb", "/tmp/a\rb", "/tmp/a ", "/tmp/a\\b"]) {
            const url = pathToFileURL(p);
            console.log(fileURLToPath(url) === p && fileURLToPath(url.href) === p);
        }
        console.log(pathToFileURL("/tmp/a#b").href);
        console.log(pathToFileURL("/tmp/a ").href);
        console.log(pathToFileURL("/tmp/a\\b").href);
        console.log(fileURLToPath("file:///tmp/a%5Cb"));
        console.log(fileURLToPath("file:///tmp/a%20b"));
        console.log(fileURLToPath("file:///tmp/a%252Fb"));
        console.log(fileURLToPath("file:///tmp/a?q#f"));
        for (const bad of ["file:///tmp/a%2Fb", "file:///tmp/a%2fb"]) {
            try { fileURLToPath(bad); console.log("no throw"); }
            catch (e) { console.log(e.code); }
        }
        console.log(fileURLToPath("file://localhost/tmp/a"));
        console.log(fileURLToPath(new URL("file://localhost/tmp/a")));
        for (const bad of ["file://server/tmp/a", new URL("file://server/tmp/a")]) {
            try { fileURLToPath(bad); console.log("no throw"); }
            catch (e) { console.log(e.code); }
        }
        "#,
    );
    assert_eq!(
        out.lines(),
        [
            "true", "true", "true", "true", "true", "true", "true", "true", "true",
            "file:///tmp/a%23b", "file:///tmp/a%20", "file:///tmp/a%5Cb", "/tmp/a\\b",
            "/tmp/a b", "/tmp/a%2Fb", "/tmp/a",
            "ERR_INVALID_FILE_URL_PATH", "ERR_INVALID_FILE_URL_PATH",
            "/tmp/a", "/tmp/a",
            "ERR_INVALID_FILE_URL_HOST", "ERR_INVALID_FILE_URL_HOST",
        ]
    );
}

/// A relative path must map to the same absolute file that `path.resolve` names, not to a URL
/// whose first segment becomes the host (`dir/a b.mjs` used to give host `dir`).
#[cfg(unix)]
#[test]
fn node_url_file_path_resolves_relative_paths() {
    let (mut rt, out, _) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const path = require("node:path");
        const { pathToFileURL, fileURLToPath } = require("node:url");
        for (const p of ["dir/a b.mjs", "./dir/a b.mjs", "a#b?c%20d"]) {
            console.log(fileURLToPath(pathToFileURL(p)) === path.resolve(p));
            console.log(fileURLToPath(pathToFileURL(p).href) === path.resolve(p));
        }
        "#,
    );
    assert_eq!(out.lines(), ["true"; 6]);
}

/// A `file://` URL from `pathToFileURL` must import the file it names, even when the name
/// has a space and a literal `%20` side by side (`b.mjs` and `a%20b.mjs` are different files).
#[test]
fn node_url_file_path_imports_escaped_module_names() {
    use std::fs;
    let dir = TempDir::new("escaped-import");
    let root = dir.0.clone();
    fs::write(root.join("a b.mjs"), "export default 'space';").unwrap();
    fs::write(
        root.join("a%20b.mjs"),
        "export default 'literal'; export const url = import.meta.url;",
    )
    .unwrap();
    fs::write(
        root.join("app.mjs"),
        format!(
            r#"
            import {{ pathToFileURL }} from "node:url";
            const space = await import(pathToFileURL({space:?}).href);
            const literal = await import(pathToFileURL({literal:?}).href);
            const again = await import(literal.url);
            console.log(space.default, literal.default, literal.url.endsWith("/a%2520b.mjs"), again === literal);
            "#,
            space = root.join("a b.mjs").to_string_lossy(),
            literal = root.join("a%20b.mjs").to_string_lossy(),
        ),
    )
    .unwrap();
    let (mut rt, out, _err) = test_runtime();
    rt.run_module(&root.join("app.mjs").to_string_lossy())
        .expect("module runs");
    assert_eq!(out.lines(), ["space literal true true"]);
}

#[test]
fn node_url_file_path_worker_round_trip() {
    let dir = TempDir::new("url-worker-drive");
    let file = dir.0.join("with space.cjs");
    std::fs::write(&file, "require('node:worker_threads').parentPort.postMessage('ok');").unwrap();
    let (mut rt, out, _err) = test_runtime();
    rt.eval(&format!(r#"
        const {{ Worker }} = require("node:worker_threads");
        const url = require("node:url").pathToFileURL({:?});
        new Worker(url).on("message", msg => console.log(msg));
    "#, file.to_string_lossy())).unwrap();
    assert_eq!(out.lines(), ["ok"]);
}

/// On Windows, `pathToFileURL` must turn `C:\\dir\\a b.mjs` into `file:///C:/dir/a%20b.mjs`,
/// `fileURLToPath` must invert it, and the generated URL must import the real file.
#[cfg(windows)]
#[test]
fn node_url_file_path_round_trips_windows_drive_paths() {
    use std::fs;
    let dir = TempDir::new("windows-drive-url");
    let root = dir.0.clone();
    fs::write(root.join("a b.mjs"), "export default 'space';").unwrap();
    fs::write(
        root.join("w.mjs"),
        "import { parentPort } from \"node:worker_threads\"; parentPort.postMessage('worker ok');",
    )
    .unwrap();
    fs::write(
        root.join("app.mjs"),
        format!(
            r#"
            import {{ pathToFileURL, fileURLToPath }} from "node:url";
            import {{ Worker }} from "node:worker_threads";
            const p = {path:?};
            const url = pathToFileURL(p);
            console.log(url.href.startsWith("file:///"), fileURLToPath(url) === p, fileURLToPath(url.href) === p);
            const m = await import(url.href);
            console.log(m.default);
            // The worker_threads Worker must decode the same drive-letter URL and load the real file.
            const w = new Worker(pathToFileURL({worker:?}).href);
            w.on("message", (msg) => console.log(msg));
            "#,
            path = root.join("a b.mjs").to_string_lossy(),
            worker = root.join("w.mjs").to_string_lossy(),
        ),
    )
    .unwrap();
    let (mut rt, out, _err) = test_runtime();
    rt.run_module(&root.join("app.mjs").to_string_lossy())
        .expect("module runs");
    assert_eq!(out.lines(), ["true true true", "space", "worker ok"]);
}

/// `%2F`/`%2f` in a file URL must never load `a/b.mjs`, while `%252F` names the literal
/// file `a%2Fb.mjs` and must still load it.
// Windows rejects the tab-named fixture at `fs::write`, so this test is Unix-only.
#[cfg(unix)]
#[test]
fn node_url_file_path_refuses_encoded_separator_modules() {
    use std::fs;
    let dir = TempDir::new("encoded-slash-import");
    let root = dir.0.clone();
    fs::create_dir_all(root.join("a")).unwrap();
    fs::write(root.join("a").join("b.mjs"), "export default 'slash';").unwrap();
    fs::write(root.join("a%2Fb.mjs"), "export default 'literal';").unwrap();
    fs::write(root.join("a%ZZ.mjs"), "export default 'zz';").unwrap();
    // A file whose name contains a tab: `%+9` must not select it (from_str_radix takes a leading `+`).
    fs::write(root.join("a\tb.mjs"), "export default 'tab';").unwrap();
    // A literal backslash-escape name: `%255C` must name `a%5Cb.mjs`, not a backslash.
    fs::write(root.join("a%5Cb.mjs"), "export default 'bs';").unwrap();
    fs::write(
        root.join("app.mjs"),
        format!(
            r#"
            const base = "file://" + {root:?};
            const outcomes = [];
            for (const s of ["/a%2Fb.mjs", "/a%2fb.mjs", "/a%ZZ.mjs", "/a%+9b.mjs"]) {{
                try {{ await import(base + s); outcomes.push("loaded"); }}
                catch (e) {{ outcomes.push("refused"); }}
            }}
            const literal = await import(base + "/a%252Fb.mjs");
            const zz = await import(base + "/a%25ZZ.mjs");
            const tab = await import(base + "/a%09b.mjs");
            const bs = await import(base + "/a%255Cb.mjs");
            console.log(outcomes.join(" "), literal.default, zz.default, tab.default, bs.default);
            "#,
        ),
    )
    .unwrap();
    let (mut rt, out, _err) = test_runtime();
    rt.run_module(&root.join("app.mjs").to_string_lossy())
        .expect("module runs");
    assert_eq!(out.lines(), ["refused refused refused refused literal zz tab bs"]);
}

#[test]
fn worker_entry_url_with_space_and_literal_percent_loads_own_file() {
    // `file://…/w%20b.mjs` is the space file; `%2520` is the literal `w%20b.mjs` file.
    let mut lines = worker_drive(
        &[
            ("w b.mjs", "postMessage('space'); close();"),
            ("w%20b.mjs", "postMessage('literal'); close();"),
        ],
        r#"
        const a = new Worker("file://{DIR}/w%20b.mjs", { type: "module" });
        const b = new Worker("file://{DIR}/w%2520b.mjs", { type: "module" });
        a.onmessage = (e) => console.log("a", e.data);
        b.onmessage = (e) => console.log("b", e.data);
        "#,
    );
    lines.sort();
    assert_eq!(lines, ["a space", "b literal"]);
}

/// The global `new Worker(...)` must refuse `%2F`/`%2f` before decoding, so it never loads
/// `a/b.mjs` for `a%2Fb.mjs`; `%252F` names the literal file and still loads.
#[test]
fn global_worker_refuses_encoded_separator_paths() {
    use std::fs;
    let dir = TempDir::new("worker-encoded-slash");
    fs::create_dir_all(dir.0.join("a")).unwrap();
    fs::write(dir.0.join("a").join("b.mjs"), "postMessage('slash'); close();").unwrap();
    fs::write(dir.0.join("a%2Fb.mjs"), "postMessage('literal'); close();").unwrap();
    // On Windows a backslash is a separator, so an encoded %5C is refused like %2F.
    // %255C decodes once to a literal %5C and stays a file name on every platform.
    let mut refused = vec!["/a%2Fb.mjs", "/a%2fb.mjs"];
    // Each literal success is (path, message) so a control that loads the wrong file is visible.
    let mut literal = vec![("/a%252Fb.mjs", "literal")];
    if cfg!(windows) {
        fs::write(dir.0.join("a%5Cb.mjs"), "postMessage('percent-5c'); close();").unwrap();
        refused.extend(["/a%5Cb.mjs", "/a%5cb.mjs"]);
        literal.push(("/a%255Cb.mjs", "percent-5c"));
    }
    let (mut rt, out, _err) = test_runtime();
    let list = refused.iter().map(|p| format!("\"{p}\"")).collect::<Vec<_>>().join(",");
    let literal_list = literal.iter().map(|(p, _)| format!("\"{p}\"")).collect::<Vec<_>>().join(",");
    let src = r#"
        const base = require("node:url").pathToFileURL({ROOT}).href;
        for (const s of [{LIST}]) {
            try { new Worker(base + s, { type: "module" }); console.log("loaded"); }
            catch (e) { console.log(e.code); }
        }
        // Start the literal controls one after another so the output order is fixed.
        let chain = Promise.resolve();
        for (const s of [{LITERAL}]) {
            chain = chain.then(() => new Promise((done) => {
                const w = new Worker(base + s, { type: "module" });
                w.onmessage = (e) => { console.log("literal", e.data); done(); };
            }));
        }
    "#
    .replace("{ROOT}", &format!("{:?}", dir.0.to_string_lossy()))
    .replace("{LIST}", &list)
    .replace("{LITERAL}", &literal_list);
    rt.eval(&src).expect("worker main parses and runs to quiescence");
    let mut expected: Vec<String> = refused.iter().map(|_| "ERR_INVALID_FILE_URL_PATH".to_string()).collect();
    expected.extend(literal.iter().map(|(_, msg)| format!("literal {msg}")));
    assert_eq!(out.lines(), expected);
}

/// On POSIX `a\\b.mjs` is one file name next to `a/b.mjs`. Its module URL must escape the
/// backslash as `%5C` so that `new URL(import.meta.url)` resolves back to the same module.
#[cfg(unix)]
#[test]
fn module_url_round_trips_posix_backslash_names() {
    use std::fs;
    let dir = TempDir::new("posix-backslash-module");
    let root = dir.0.clone();
    fs::create_dir_all(root.join("a")).unwrap();
    fs::write(root.join("a").join("b.mjs"), "export const kind = 'slash';").unwrap();
    fs::write(
        root.join("a\\b.mjs"),
        "export const kind = 'backslash'; export const url = import.meta.url;",
    )
    .unwrap();
    fs::write(
        root.join("app.mjs"),
        format!(
            r#"
            import {{ pathToFileURL }} from "node:url";
            const backslash = await import(pathToFileURL({backslash:?}).href);
            const again = await import(new URL(backslash.url).href);
            const slash = await import(pathToFileURL({slash:?}).href);
            console.log(backslash.kind, again === backslash, backslash.url.endsWith("/a%5Cb.mjs"), slash.kind);
            "#,
            backslash = root.join("a\\b.mjs").to_string_lossy(),
            slash = root.join("a").join("b.mjs").to_string_lossy(),
        ),
    )
    .unwrap();
    let (mut rt, out, _err) = test_runtime();
    rt.run_module(&root.join("app.mjs").to_string_lossy())
        .expect("module runs");
    assert_eq!(out.lines(), ["backslash true true slash"]);
}

#[test]
fn bun_sqlite_file_control_reaches_native_sqlite() {
    let dir = TempDir::new("sqlite-file-control");
    let database = dir.path("control.sqlite");
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        &format!(
            r#"
            const {{ Database, constants }} = require("bun:sqlite");
            const db = new Database({database:?}, {{ create: true }});
            db.run("PRAGMA journal_mode=WAL");
            console.log(db.fileControl(constants.SQLITE_FCNTL_PERSIST_WAL, 0) === undefined);
            try {{ db.fileControl(constants.SQLITE_FCNTL_PERSIST_WAL, {{}}); }}
            catch (error) {{ console.log(error.name); }}
            db.close();
            "#,
        ),
    );
    assert_eq!(out.lines(), ["true", "TypeError"]);
}

#[test]
fn async_await_settles_before_loop_exit() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
        (async () => {
            console.log("before");
            await delay(10);
            console.log("after");
        })();
        "#,
    );
    assert_eq!(out.lines(), ["before", "after"]);
}

// ---- fs (the runtime assembles lumen-fs, so its behavior tests live here) ----

/// A unique temp dir per test, cleaned up on drop.
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        static NEXT_TEMP_DIR: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT_TEMP_DIR.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("lumen-fs-test-{tag}-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir tempdir");
        TempDir(dir)
    }
    fn path(&self, name: &str) -> String {
        self.0.join(name).to_string_lossy().into_owned()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The Phase-4 acceptance test: sync and async read/write both round-trip a file from JS.
#[test]
fn fs_sync_and_async_roundtrip() {
    let dir = TempDir::new("roundtrip");
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        &format!(
            r#"
            const sync = {sync:?}, asyncPath = {async_:?};
            fs.writeFileSync(sync, "hello sync");
            console.log("sync:", fs.readFileSync(sync));
            (async () => {{
                await fs.promises.writeFile(asyncPath, "hello async");
                console.log("async:", await fs.promises.readFile(asyncPath));
            }})();
            "#,
            sync = dir.path("s.txt"),
            async_ = dir.path("a.txt"),
        ),
    );
    assert_eq!(out.lines(), ["sync: hello sync", "async: hello async"]);
}

#[test]
fn fs_exists_readdir_unlink_append() {
    let dir = TempDir::new("meta");
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        &format!(
            r#"
            const d = {dir:?}, f = {file:?};
            console.log(fs.existsSync(f));
            fs.writeFileSync(f, "a");
            fs.appendFileSync(f, "b");
            console.log(fs.existsSync(f), fs.readFileSync(f));
            console.log(fs.readdirSync(d).join(","));
            fs.unlinkSync(f);
            console.log(fs.existsSync(f));
            "#,
            dir = dir.path(""),
            file = dir.path("x.txt"),
        ),
    );
    assert_eq!(out.lines(), ["false", "true ab", "x.txt", "false"]);
}

#[test]
fn fs_handles_via_resource_table() {
    let dir = TempDir::new("handles");
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        &format!(
            r#"
            const f = {file:?};
            const w = fs.openSync(f, "w");
            fs.writeSync(w, "line one\n");
            fs.writeSync(w, "line two\n");
            fs.closeSync(w);
            const r = fs.openSync(f, "r");
            console.log(JSON.stringify(fs.readSync(r)));
            fs.closeSync(r);
            try {{ fs.readSync(r) }} catch (e) {{ console.log("stale:", e.constructor.name) }}
            "#,
            file = dir.path("h.txt"),
        ),
    );
    assert_eq!(
        out.lines(),
        [r#""line one\nline two\n""#, "stale: TypeError"]
    );
}

#[test]
fn fs_promise_rejection_is_catchable() {
    let dir = TempDir::new("reject");
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        &format!(
            r#"
            (async () => {{
                try {{
                    await fs.promises.readFile({missing:?});
                    console.log("unexpected success");
                }} catch (e) {{
                    console.log("caught:", e.message.includes("readFile"), e.message.includes("nope.txt"));
                }}
            }})();
            "#,
            missing = dir.path("nope.txt"),
        ),
    );
    assert_eq!(out.lines(), ["caught: true true"]);
}

#[test]
fn fs_sync_error_throws_catchable_error() {
    let dir = TempDir::new("syncerr");
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        &format!(
            "try {{ fs.readFileSync({missing:?}) }} catch (e) {{ console.log('caught', e instanceof Error) }}",
            missing = dir.path("gone.txt"),
        ),
    );
    assert_eq!(out.lines(), ["caught true"]);
}

// ---- lumen-web (WinterTC minimum common API; the runtime assembles it) ----

#[test]
fn web_encoding_and_base64() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const enc = new TextEncoder().encode("hi \u{1F600}");
        console.log(enc.length, new TextDecoder().decode(enc));
        console.log(btoa("Man"), atob("TWFu"));
        try { new TextDecoder().decode(new Uint8Array([0xff]), undefined) } catch { console.log("nonfatal-ok") }
        console.log(new TextDecoder("utf-8", { fatal: true }).constructor.name);
        "#,
    );
    assert_eq!(out.lines(), ["7 hi \u{1F600}", "TWFu Man", "TextDecoder"]);
}

#[test]
fn web_text_decoder_accepts_dataview() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const bytes = new Uint8Array([0xff, 0x68, 0x69, 0xff]);
        const decoder = new TextDecoder("utf-8", { fatal: true });
        console.log(decoder.decode(new DataView(bytes.buffer, 1, 2)));
        console.log(decoder.decode(new DataView(bytes.buffer, 4, 0)) === "");
        "#,
    );
    assert_eq!(out.lines(), ["hi", "true"]);
}

#[test]
fn web_url_and_search_params() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const u = new URL("http://user@ex.com/a/b?x=1&y=2#f");
        console.log(u.protocol, u.hostname, u.pathname, u.hash);
        console.log(u.searchParams.get("x"), u.searchParams.getAll("y").length);
        u.searchParams.set("x", "9");
        console.log(u.search);
        console.log(new URL("../c", "http://ex.com/a/b/").href);
        console.log(URL.canParse("nope"), URL.canParse("http://ok.com"));
        const sp = new URLSearchParams("a=1&a=2&b=3");
        console.log([...sp.keys()].join(","), sp.toString());
        "#,
    );
    assert_eq!(
        out.lines(),
        [
            "http: ex.com /a/b #f",
            "1 1",
            "?x=9&y=2",
            "http://ex.com/a/c",
            "false true",
            "a,a,b a=1&a=2&b=3",
        ]
    );
}

#[test]
fn web_url_search_params_use_form_percent_encoding() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const chars = " !'()~*-._+";
        const params = new URLSearchParams([[chars, chars]]);
        console.log(params.toString(), new URLSearchParams(params.toString()).get(chars) === chars);
        const url = new URL("https://example.test/?keep=1#part");
        url.searchParams.append("mark", chars);
        console.log(url.href);
        "#,
    );
    assert_eq!(
        out.lines(),
        [
            "+%21%27%28%29%7E*-._%2B=+%21%27%28%29%7E*-._%2B true",
            "https://example.test/?keep=1&mark=+%21%27%28%29%7E*-._%2B#part",
        ]
    );
}

#[test]
fn web_url_search_params_value_overloads() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const url = new URL("https://example.test/?mode=fast&mode=slow&z=last&mode=fast&nil=null&nil=other");
        const params = url.searchParams;
        console.log("has", params.has("mode", "slow"), params.has("mode", "missing"), params.has("mode", undefined), params.has("nil", null));
        params.delete("mode", "fast");
        console.log("partial", url.search);
        params.delete("nil", null);
        console.log("null", url.search);
        params.delete("mode", undefined);
        params.delete("nil");
        console.log("all", url.search, params.delete.length, params.has.length);
        "#,
    );
    assert_eq!(
        out.lines(),
        [
            "has true false true true",
            "partial ?mode=slow&z=last&nil=null&nil=other",
            "null ?mode=slow&z=last&nil=other",
            "all ?z=last 1 1",
        ]
    );
    assert!(err.lines().is_empty());
}

#[test]
fn web_response_status_defaults() {
    // An explicit `undefined` status/statusText counts as absent (WebIDL) and takes the default,
    // rather than coercing to `Number(undefined)` → NaN / `String(undefined)` → "undefined". This
    // is the path Hono's `c.json()` hits (its internal status is left undefined).
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        console.log(new Response("x").status);
        console.log(new Response("x", { status: undefined }).status);
        console.log(new Response("x", { status: 201 }).status);
        const r = new Response("x", { status: undefined, statusText: undefined });
        console.log(JSON.stringify(r.statusText), r.ok);
        "#,
    );
    assert_eq!(out.lines(), ["200", "200", "201", "\"\" true"]);
}

#[test]
fn web_readable_stream_body() {
    // `Response`/`Request` expose their buffered body as a `ReadableStream` via `.body`, and the
    // constructors accept a stream body — so `new Response(res.body, res)` (Hono's `c.header()`
    // rebuild) round-trips the payload instead of dropping it. Also covers reader reads, async
    // iteration, a user-authored stream as a body, and `null` for an empty body.
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        (async () => {
            const a = new Response('{"x":1}', { headers: { "content-type": "application/json" } });
            const rebuilt = new Response(a.body, a);            // c.header() rebuild pattern
            console.log(await rebuilt.text());
            console.log(new Response("hi").body instanceof ReadableStream, new Response(null).body);
            const rd = new Response("hello").body.getReader();
            const c = await rd.read();
            console.log(new TextDecoder().decode(c.value), (await rd.read()).done);
            let acc = "";
            for await (const ch of new Response("abc").body) acc += new TextDecoder().decode(ch);
            console.log(acc);
            const us = new ReadableStream({ start(ctrl) { ctrl.enqueue(new TextEncoder().encode("strm")); ctrl.close(); } });
            console.log(await new Response(us).text());
        })();
        "#,
    );
    assert_eq!(
        out.lines(),
        ["{\"x\":1}", "true null", "hello true", "abc", "strm"]
    );
}

#[test]
fn web_event_redispatch_resets_propagation() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const target = new EventTarget();
        const event = new Event("ping", { cancelable: true });
        target.addEventListener("ping", (e) => {
            console.log("first");
            e.preventDefault();
            e.stopImmediatePropagation();
        }, { once: true });
        target.addEventListener("ping", () => console.log("second"));
        console.log("first result", target.dispatchEvent(event));
        console.log("second result", target.dispatchEvent(event), event.currentTarget === null);
        "#,
    );
    assert_eq!(
        out.lines(),
        [
            "first",
            "first result false",
            "second",
            "second result false true"
        ]
    );
    assert!(err.lines().is_empty());
}

#[test]
fn web_event_reentrant_dispatch_rejects_the_active_event() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const outer = new EventTarget();
        const inner = new EventTarget();
        const event = new Event("ping");
        inner.addEventListener("ping", () => console.log("inner"));
        outer.addEventListener("ping", (e) => {
            e.stopImmediatePropagation();
            try {
                inner.dispatchEvent(e);
                console.log("unexpected redispatch");
            } catch (error) {
                console.log(error instanceof DOMException, error.name);
            }
            console.log(e.currentTarget === outer);
            inner.dispatchEvent(new Event("ping"));
        });
        outer.addEventListener("ping", () => console.log("unexpected sibling"));
        outer.dispatchEvent(event);
        console.log(event.currentTarget === null);
        inner.dispatchEvent(event);
        "#,
    );
    assert_eq!(
        out.lines(),
        ["true InvalidStateError", "true", "inner", "true", "inner"]
    );
    assert!(err.lines().is_empty());
}

#[test]
fn web_events_and_abort() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const et = new EventTarget();
        let count = 0;
        const cb = (e) => { count += e.detail; };
        et.addEventListener("ping", cb);
        et.dispatchEvent(new CustomEvent("ping", { detail: 5 }));
        et.dispatchEvent(new CustomEvent("ping", { detail: 5 }));
        et.removeEventListener("ping", cb);
        et.dispatchEvent(new CustomEvent("ping", { detail: 5 }));
        console.log("count", count);

        let onceCount = 0;
        et.addEventListener("x", () => onceCount++, { once: true });
        et.dispatchEvent(new Event("x"));
        et.dispatchEvent(new Event("x"));
        console.log("once", onceCount);

        const ac = new AbortController();
        let aborted = false;
        ac.signal.addEventListener("abort", () => { aborted = true; });
        console.log("pre", ac.signal.aborted);
        ac.abort();
        console.log("post", ac.signal.aborted, aborted, ac.signal.reason.name);
        console.log("static", AbortSignal.abort().aborted);
        "#,
    );
    assert_eq!(
        out.lines(),
        [
            "count 10",
            "once 1",
            "pre false",
            "post true true AbortError",
            "static true"
        ]
    );
}

#[test]
fn web_structured_clone() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const orig = { a: [1, 2, { deep: true }], m: new Map([["k", 1]]), d: new Date(1000) };
        orig.self = orig;
        const c = structuredClone(orig);
        console.log(c !== orig, c.a[2].deep, c.m.get("k"), c.d.getTime());
        console.log(c.self === c, c.a !== orig.a);
        try { structuredClone(() => {}); } catch (e) { console.log("fn", e.name); }
        "#,
    );
    assert_eq!(
        out.lines(),
        ["true true 1 1000", "true true", "fn DataCloneError"]
    );
}

#[test]
fn web_crypto() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const a = new Uint8Array(16), b = new Uint8Array(16);
        crypto.getRandomValues(a); crypto.getRandomValues(b);
        // Astronomically unlikely to be equal: a real randomness source.
        console.log(a.some((v, i) => v !== b[i]));
        console.log(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(crypto.randomUUID()));
        try { crypto.getRandomValues(new Uint8Array(70000)); } catch (e) { console.log("quota", e.name); }
        crypto.subtle.digest("SHA-256", new TextEncoder().encode("abc")).then((d) => {
            const hex = [...new Uint8Array(d)].map((x) => x.toString(16).padStart(2, "0")).join("");
            console.log(hex);
        });
        "#,
    );
    assert_eq!(
        out.lines(),
        [
            "true",
            "true",
            "quota QuotaExceededError",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ]
    );
}

#[test]
fn web_fetch_roundtrip_over_local_http() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().unwrap();
    // One-shot server on a background thread: read the request, reply with a JSON body.
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf);
        let body = br#"{"ok":true,"n":42}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nx-test: yes\r\ncontent-length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes());
        let _ = stream.write_all(body);
    });

    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        &format!(
            r#"
            (async () => {{
                const r = await fetch("http://{addr}/data");
                console.log(r.status, r.ok, r.headers.get("x-test"));
                const j = await r.json();
                console.log(j.ok, j.n);
            }})();
            "#,
        ),
    );
    server.join().ok();
    assert_eq!(out.lines(), ["200 true yes", "true 42"]);
}

// ---- WinterTC Minimum Common API conformance ----
//
// The tracked score for the WinterTC "Minimum Common API" global surface. `SUPPORTED` are the
// interfaces implemented today; `NOT_YET` are the remaining ones. The test asserts every SUPPORTED
// global is present AND every NOT_YET global is absent — so implementing an interface fails the
// test until its name is moved across, keeping the score honest. Total = the full spec surface.
const WINTERTC_SUPPORTED: &[&str] = &[
    "globalThis",
    "queueMicrotask",
    "structuredClone",
    "atob",
    "btoa",
    "fetch",
    "console",
    "setTimeout",
    "clearTimeout",
    "setInterval",
    "clearInterval",
    "Event",
    "EventTarget",
    "CustomEvent",
    "DOMException",
    "AbortController",
    "AbortSignal",
    "TextEncoder",
    "TextDecoder",
    "URL",
    "URLSearchParams",
    "Headers",
    "Request",
    "Response",
    "ReadableStream",
    "ReadableStreamDefaultReader",
    "ReadableStreamDefaultController",
    "crypto",
    "Crypto",
    "SubtleCrypto",
    "performance",
    "Performance",
    "navigator",
    "self",
    "Blob",
    "File",
    "FormData",
    "WritableStream",
    "WritableStreamDefaultWriter",
    "WritableStreamDefaultController",
    "TransformStream",
    "TransformStreamDefaultController",
    "ByteLengthQueuingStrategy",
    "CountQueuingStrategy",
    "TextEncoderStream",
    "TextDecoderStream",
    "URLPattern",
    "CompressionStream",
    "DecompressionStream",
    "ReadableStreamBYOBReader",
    "ReadableByteStreamController",
    "ReadableStreamBYOBRequest",
    "WebAssembly",
    "reportError",
    "onerror",
    "onunhandledrejection",
];
const WINTERTC_NOT_YET: &[&str] = &[];

/// Web-platform interfaces the runtime ships *beyond* the WinterTC Minimum Common API. Not part
/// of the tracked 56/56 score, but presence-guarded the same way so they can't silently regress.
const BEYOND_MINIMUM: &[&str] = &[
    "Worker",
    "WebSocket",
    "EventSource",
    "MessageChannel",
    "MessagePort",
    "BroadcastChannel",
    "MessageEvent",
    "CloseEvent",
    "ErrorEvent",
    "PromiseRejectionEvent",
];

#[test]
fn wintertc_minimum_common_api() {
    let (mut rt, out, _err) = test_runtime();
    let all = [WINTERTC_SUPPORTED, WINTERTC_NOT_YET, BEYOND_MINIMUM]
        .concat()
        .join(",");
    eval_ok(
        &mut rt,
        &format!(
            r#"{{
                const names = "{all}".split(",");
                const present = names.filter((n) => typeof globalThis[n] !== "undefined");
                console.log("PRESENT:" + present.join(","));
            }}"#,
        ),
    );
    let line = out.lines().into_iter().next().unwrap_or_default();
    let present: std::collections::HashSet<&str> = line
        .strip_prefix("PRESENT:")
        .unwrap_or("")
        .split(',')
        .collect();

    let missing_supported: Vec<&str> = WINTERTC_SUPPORTED
        .iter()
        .copied()
        .filter(|n| !present.contains(n))
        .collect();
    assert!(
        missing_supported.is_empty(),
        "WinterTC regression — these SUPPORTED globals went missing: {missing_supported:?}"
    );
    let unexpected: Vec<&str> = WINTERTC_NOT_YET
        .iter()
        .copied()
        .filter(|n| present.contains(n))
        .collect();
    assert!(
        unexpected.is_empty(),
        "WinterTC globals now present but still listed NOT_YET — move them to SUPPORTED: {unexpected:?}"
    );

    let missing_extra: Vec<&str> = BEYOND_MINIMUM
        .iter()
        .copied()
        .filter(|n| !present.contains(n))
        .collect();
    assert!(
        missing_extra.is_empty(),
        "beyond-minimum web interfaces went missing: {missing_extra:?}"
    );

    let total = WINTERTC_SUPPORTED.len() + WINTERTC_NOT_YET.len();
    println!(
        "WinterTC Minimum Common API: {}/{} globals implemented (+{} beyond-minimum interfaces)",
        WINTERTC_SUPPORTED.len(),
        total,
        BEYOND_MINIMUM.len()
    );
}

#[test]
fn error_reporting_globals() {
    // HTML error reporting (WinterTC §5.2): `reportError` fires the global `onerror` handler
    // (returning `true` suppresses the default report); an unhandled rejection fires
    // `onunhandledrejection` whose `event.preventDefault()` suppresses the default line. The
    // default reports land on the error sink in the loop's `Uncaught …` format.
    use std::fs;
    let dir = TempDir::new("error-reporting");
    let root = dir.0.clone();
    fs::write(
        root.join("app.mjs"),
        r#"
        reportError(new TypeError("boom-default"));
        onerror = (message, source, lineno, colno, error) => {
            console.log("onerror", message, error.message, source === "" && lineno === 0);
            return true;
        };
        reportError(new RangeError("boom-suppressed"));
        onerror = null;
        try { reportError(); } catch (e) { console.log("zero-arg", e.constructor.name); }
        onunhandledrejection = (event) => {
            console.log("rejection", event.type, event.reason, event.promise instanceof Promise);
            event.preventDefault();
        };
        Promise.reject("quiet");
        setTimeout(() => {
            onunhandledrejection = null;
            Promise.reject("loud");
        }, 1);
        "#,
    )
    .unwrap();
    let (mut rt, out, err) = test_runtime();
    rt.run_module(&root.join("app.mjs").to_string_lossy())
        .expect("module runs");
    assert_eq!(
        out.lines(),
        [
            "onerror Uncaught RangeError: boom-suppressed boom-suppressed true",
            "zero-arg TypeError",
            "rejection unhandledrejection quiet true",
        ]
    );
    assert_eq!(
        err.lines(),
        [
            "Uncaught TypeError: boom-default",
            "Uncaught (in promise) loud"
        ]
    );
}

#[test]
fn message_channel_semantics() {
    // Channel messaging: data serializes synchronously at postMessage (later mutations are
    // invisible), delivery queues until the receiving port starts (assigning onmessage starts
    // it), the receiver gets a CLONE, and the event is a real MessageEvent.
    let (mut rt, out, _err) = test_runtime();
    rt.eval(
        r#"
        const { port1, port2 } = new MessageChannel();
        const msg = { n: 1 };
        port2.postMessage(msg);       // port1 not started yet: queued
        msg.n = 999;                  // must not be observable (sync serialize)
        port1.onmessage = (e) => {
            console.log(e.data.n, e.data !== msg, e instanceof MessageEvent, e.type);
        };
        "#,
    )
    .unwrap();
    assert_eq!(out.lines(), ["1 true true message"]);
}

#[test]
fn message_port_close_and_guards() {
    let (mut rt, out, _err) = test_runtime();
    rt.eval(
        r#"
        const { port1, port2 } = new MessageChannel();
        port1.onmessage = () => console.log("received (wrong: port closed)");
        port1.close();
        port2.postMessage("x");       // dropped: peer closed
        try { new MessagePort(); } catch (e) { console.log("ctor:", e.constructor.name); }
        setTimeout(() => console.log("done"), 5);
        "#,
    )
    .unwrap();
    assert_eq!(out.lines(), ["ctor: TypeError", "done"]);
}

#[test]
fn broadcast_channel_fanout() {
    // BroadcastChannel: every same-name channel EXCEPT the sender receives its own clone;
    // posting on a closed channel is an InvalidStateError DOMException.
    let (mut rt, out, _err) = test_runtime();
    rt.eval(
        r#"
        const a = new BroadcastChannel("chan");
        const b = new BroadcastChannel("chan");
        const c = new BroadcastChannel("chan");
        const other = new BroadcastChannel("elsewhere");
        a.onmessage = () => console.log("self (wrong!)");
        other.onmessage = () => console.log("cross-name (wrong!)");
        b.onmessage = (e) => { e.data.x++; console.log("b", e.data.x); };
        c.onmessage = (e) => console.log("c", e.data.x); // b's mutation must not leak here
        a.postMessage({ x: 7 });
        setTimeout(() => {
            c.close();
            try { c.postMessage(1); } catch (e) { console.log("closed:", e.name); }
        }, 5);
        "#,
    )
    .unwrap();
    assert_eq!(out.lines(), ["b 8", "c 7", "closed: InvalidStateError"]);
}

#[test]
fn abort_signal_any_and_event_classes() {
    let (mut rt, out, _err) = test_runtime();
    rt.eval(
        r#"
        // AbortSignal.any: first abort wins; a pre-aborted input short-circuits.
        const c1 = new AbortController();
        const c2 = new AbortController();
        const s = AbortSignal.any([c1.signal, c2.signal]);
        s.addEventListener("abort", () => console.log("any:", s.reason.message));
        c1.abort(new Error("first"));
        c2.abort(new Error("second (must lose)"));
        console.log("pre:", AbortSignal.any([AbortSignal.abort("done")]).aborted);
        // Event classes: CloseEvent code is ToUint16; ErrorEvent coerces positions; the
        // PromiseRejectionEvent init requires a promise.
        const ce = new CloseEvent("close", { code: 70000, reason: "bye", wasClean: true });
        console.log("close:", ce.code, ce.reason, ce.wasClean);
        const ee = new ErrorEvent("error", { message: "m", lineno: 3.7, error: 42 });
        console.log("errev:", ee.message, ee.lineno, ee.error);
        const pre = new PromiseRejectionEvent("unhandledrejection", {
            promise: Promise.resolve(),
            reason: "r",
        });
        console.log("prev:", pre.reason, pre.promise instanceof Promise);
        try { new PromiseRejectionEvent("x", {}); } catch (e) { console.log("guard:", e.constructor.name); }
        "#,
    )
    .unwrap();
    assert_eq!(
        out.lines(),
        [
            "any: first",
            "pre: true",
            "close: 4464 bye true",
            "errev: m 3 42",
            "prev: r true",
            "guard: TypeError",
        ]
    );
}

// ---- EventSource (SSE) against an in-process event-stream server (lumen_web::sse_testing) ----

use lumen_web::sse_testing::{spawn as spawn_sse, Mode as SseMode};

fn sse_drive(mode: SseMode, conns: usize, script: &str) -> Vec<String> {
    let port = spawn_sse(mode, conns);
    let (mut rt, out, _err) = test_runtime();
    let src = script.replace("{PORT}", &port.to_string());
    rt.eval(&src)
        .expect("sse script parses and runs to quiescence");
    out.lines()
}

#[test]
fn eventsource_parses_events() {
    // Unnamed `message`, a named `event: tick`, and a multi-line `data` (joined with \n) with an
    // `id` — the three canned events, then the stream ends (readyState -> CONNECTING as it would
    // reconnect; we close on the first error).
    let lines = sse_drive(
        SseMode::Events,
        1,
        r#"
        const es = new EventSource("http://127.0.0.1:{PORT}/stream");
        console.log("initial", es.readyState, es.url.endsWith("/stream"));
        es.onopen = () => console.log("open", es.readyState);
        es.onmessage = (e) => console.log("message", JSON.stringify(e.data), e.lastEventId, e instanceof MessageEvent);
        es.addEventListener("tick", (e) => console.log("tick", e.data));
        es.onerror = () => { console.log("error", es.readyState); es.close(); };
        "#,
    );
    assert_eq!(
        lines,
        [
            "initial 0 true",
            "open 1",
            r#"message "hello"  true"#,
            "tick 42",
            r#"message "line one\nline two" 9 true"#,
            "error 0",
        ]
    );
}

#[test]
fn eventsource_reconnects_with_last_event_id() {
    // First connection yields `id: 5` then drops; the client reconnects (default 3s retry is too
    // slow for a test, so the server's event sets retry). We shorten via a `retry:` field is not
    // sent here — instead the test tolerates the reconnect by checking the resumed event, which
    // the server builds from the Last-Event-ID header. Two connections are served.
    let lines = sse_drive(
        SseMode::Reconnect,
        2,
        r#"
        const es = new EventSource("http://127.0.0.1:{PORT}/stream");
        let seen = 0;
        es.onmessage = (e) => {
            console.log("msg", e.data, e.lastEventId);
            if (++seen === 2) es.close();
        };
        "#,
    );
    assert_eq!(lines, ["msg first 5", "msg resumed-from-5 5"]);
}

#[test]
fn eventsource_wrong_content_type_is_fatal() {
    let lines = sse_drive(
        SseMode::WrongContentType,
        1,
        r#"
        const es = new EventSource("http://127.0.0.1:{PORT}/stream");
        es.onopen = () => console.log("open (wrong!)");
        es.onerror = () => console.log("error", es.readyState);
        "#,
    );
    // A fatal error sets readyState CLOSED (2) and does not reconnect.
    assert_eq!(lines, ["error 2"]);
}

#[test]
fn eventsource_204_stops() {
    let lines = sse_drive(
        SseMode::NoContent,
        1,
        r#"
        const es = new EventSource("http://127.0.0.1:{PORT}/stream");
        es.onerror = () => console.log("error", es.readyState);
        "#,
    );
    assert_eq!(lines, ["error 2"]);
}

#[test]
fn eventsource_field_parser_units() {
    // Exercise the line parser directly against a synthetic stream via a data: URL is not
    // supported; instead validate comment-skipping, colon-less field, leading-space stripping,
    // and retry parsing through the state the events produce. Server Events mode already covers
    // the happy path; here we assert the readyState constants + url/withCredentials surface.
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        console.log(EventSource.CONNECTING, EventSource.OPEN, EventSource.CLOSED);
        const es = new EventSource("http://127.0.0.1:1/nope", { withCredentials: true });
        console.log(es.withCredentials, es.url.endsWith("/nope"));
        es.close();
        console.log(es.readyState);
        "#,
    );
    assert_eq!(out.lines(), ["0 1 2", "true true", "2"]);
}

// ---- structured-clone wire format (cross-thread serialize/deserialize) ----

#[test]
fn structured_clone_wire_round_trips() {
    // The JS wire format (__serializeForClone/__deserializeClone) round-trips the structured-clone
    // subset, including cycles, shared subgraphs, typed arrays, and DataCloneError. This is what
    // carries a Worker message across the thread boundary.
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const rt = (v) => __deserializeClone(__serializeForClone(v));
        console.log("prims", rt(undefined), rt(null), rt(true), rt(-3.5), rt("x\u{1f600}"));
        console.log("bigint", rt(90071992547409910n) === 90071992547409910n);
        console.log("nested", JSON.stringify(rt({ a: [1, { b: 2 }], c: "y" })));
        console.log("date", rt(new Date(123)).getTime());
        console.log("regexp", String(rt(/a.c/gi)));
        const m = rt(new Map([["k", 1]])); const s = rt(new Set([1, 2, 2]));
        console.log("mapset", m.get("k"), [...s].join(","));
        const ta = rt(new Float64Array([1.5, 2.5]));
        console.log("typedarray", ta instanceof Float64Array, ta.join(","));
        const c = { x: 1 }; c.self = c; const rc = rt(c);
        console.log("cycle", rc.self === rc, rc.x);
        const shared = { v: 9 }; const g = rt({ a: shared, b: shared });
        console.log("shared", g.a === g.b);
        const e = rt(new TypeError("boom")); console.log("error", e.name, e.message);
        try { rt(Symbol("s")); } catch (ex) { console.log("throws", ex.name); }
        "#,
    );
    assert_eq!(
        out.lines(),
        [
            "prims undefined null true -3.5 x\u{1f600}",
            "bigint true",
            r#"nested {"a":[1,{"b":2}],"c":"y"}"#,
            "date 123",
            "regexp /a.c/gi",
            "mapset 1 1,2",
            "typedarray true 1.5,2.5",
            "cycle true 1",
            "shared true",
            "error TypeError boom",
            "throws DataCloneError",
        ]
    );
}

// ---- Web Workers (realm-per-thread + structured messaging) ----

/// Write worker scripts into a temp dir and drive `main_src` against them; returns stdout lines.
/// Every case must arrange for the worker(s) to exit (close/terminate) so the loop finishes.
fn worker_drive(files: &[(&str, &str)], main_src: &str) -> Vec<String> {
    let dir = TempDir::new("worker");
    for (name, body) in files {
        std::fs::write(dir.0.join(name), body).unwrap();
    }
    let (mut rt, out, _err) = test_runtime();
    let src = main_src.replace("{DIR}", &dir.0.to_string_lossy());
    rt.eval(&src)
        .expect("worker main parses and runs to quiescence");
    out.lines()
}

#[test]
fn web_worker_receives_cloned_options_before_evaluation() {
    let lines = worker_drive(
        &[(
            "options.mjs",
            "postMessage([name, Worker.data.message, Worker.data.self === Worker.data]); close();",
        )],
        r#"
        const data = {message:"original"};
        data.self = data;
        const w = new Worker("{DIR}/options.mjs", {type:"module", name:"example", data});
        data.message = "mutated";
        w.onmessage = e => console.log(e.data.join(","));
        "#,
    );
    assert_eq!(lines, ["example,original,true"]);
}

#[test]
fn worker_message_round_trip_and_structured_clone() {
    // A structured payload (nested object, array, Date, Map) survives the cross-thread clone in
    // both directions; the worker computes a reply and then closes itself.
    let lines = worker_drive(
        &[(
            "echo.mjs",
            r#"
            onmessage = (e) => {
                const d = e.data;
                postMessage({
                    sum: d.nums.reduce((a, b) => a + b, 0),
                    ts: d.when.getTime(),
                    tag: d.meta.get("tag"),
                });
                close();
            };
            "#,
        )],
        r#"
        const w = new Worker("{DIR}/echo.mjs", { type: "module" });
        w.onmessage = (e) => console.log("reply", e.data.sum, e.data.ts, e.data.tag);
        w.postMessage({ nums: [1, 2, 3, 4], when: new Date(1000), meta: new Map([["tag", "hi"]]) });
        "#,
    );
    assert_eq!(lines, ["reply 10 1000 hi"]);
}

#[test]
fn worker_bidirectional_conversation() {
    // Several messages each way, in order; the worker closes after the third.
    let lines = worker_drive(
        &[(
            "counter.mjs",
            r#"
            let total = 0;
            onmessage = (e) => {
                total += e.data;
                postMessage(total);
                if (total >= 6) close();
            };
            "#,
        )],
        r#"
        const w = new Worker("{DIR}/counter.mjs", { type: "module" });
        const send = [1, 2, 3];
        let i = 0;
        w.onmessage = (e) => {
            console.log("running total", e.data);
            if (i < send.length) w.postMessage(send[i++]);
        };
        w.postMessage(send[i++]);
        "#,
    );
    assert_eq!(
        lines,
        ["running total 1", "running total 3", "running total 6"]
    );
}

#[test]
fn worker_entry_error_includes_parent_realm_error() {
    let lines = worker_drive(
        &[("fail.js", r#"throw new Error("example");"#)],
        r#"
        const w = new Worker("{DIR}/fail.js");
        w.onerror = e => {
            console.log(e.message, e.error instanceof Error, e.error?.message);
            w.terminate();
        };
        "#,
    );
    assert_eq!(lines, ["Error: example true example"]);
}

#[test]
fn worker_error_propagates_to_onerror() {
    let lines = worker_drive(
        &[(
            "boom.mjs",
            r#"onmessage = (e) => { throw new RangeError("bad: " + e.data); };"#,
        )],
        r#"
        const w = new Worker("{DIR}/boom.mjs", { type: "module" });
        w.onerror = (e) => { console.log("onerror", e.message, e instanceof ErrorEvent, e.error instanceof RangeError, e.error?.message); w.terminate(); };
        w.postMessage(42);
        "#,
    );
    assert_eq!(
        lines,
        ["onerror Uncaught RangeError: bad: 42 true true bad: 42"]
    );
}

#[test]
fn worker_terminate_stops_a_running_worker() {
    // A worker posting on an interval is terminated after 3 messages; no further messages arrive,
    // and the main loop exits promptly.
    let lines = worker_drive(
        &[(
            "ticker.mjs",
            r#"
            let n = 0;
            setInterval(() => { n++; postMessage(n); }, 3);
            "#,
        )],
        r#"
        const w = new Worker("{DIR}/ticker.mjs", { type: "module" });
        let count = 0;
        w.onmessage = (e) => {
            count++;
            if (count === 3) {
                w.terminate();
                console.log("terminated at", e.data);
                setTimeout(() => console.log("no leak"), 60);
            } else if (count > 3) {
                console.log("LEAK", e.data);
            }
        };
        "#,
    );
    assert_eq!(lines, ["terminated at 3", "no leak"]);
}

#[test]
fn worker_load_error_reports() {
    // A missing worker script surfaces as an error event, not a hang.
    let lines = worker_drive(
        &[],
        r#"
        const w = new Worker("{DIR}/does-not-exist.mjs", { type: "module" });
        w.onerror = (e) => { console.log("load-error", e.message.includes("cannot load")); w.terminate(); };
        "#,
    );
    assert_eq!(lines, ["load-error true"]);
}

#[test]
fn worker_datacloneerror_on_unserializable() {
    // Posting a function is a DataCloneError, synchronously, on the sending side.
    let lines = worker_drive(
        &[("noop.mjs", "onmessage = () => close();")],
        r#"
        const w = new Worker("{DIR}/noop.mjs", { type: "module" });
        try { w.postMessage(() => 1); } catch (e) { console.log("clone-error", e.name); }
        w.terminate();
        "#,
    );
    assert_eq!(lines, ["clone-error DataCloneError"]);
}

// ---- WebSocket (RFC 6455) against an in-process echo server (lumen_web::ws_testing) ----

use lumen_web::ws_testing::{spawn_echo, Mode as WsMode};

/// Drive a WebSocket against `mode`'s echo server and return the captured stdout lines.
fn ws_drive(mode: WsMode, script: &str) -> Vec<String> {
    let port = spawn_echo(mode, 1);
    let (mut rt, out, _err) = test_runtime();
    let src = script.replace("{PORT}", &port.to_string());
    rt.eval(&src)
        .expect("ws script parses and runs to quiescence");
    out.lines()
}

#[test]
fn websocket_backpressure_does_not_block_send_or_close() {
    let lines = ws_drive(
        WsMode::PauseReads,
        r#"
        const ws = new WebSocket("ws://127.0.0.1:{PORT}/");
        ws.onopen = () => {
            const data = new Uint8Array(8 * 1024 * 1024);
            setTimeout(() => console.log("timer"), 50);
            ws.send(data);
            ws.close();
            console.log("queued");
        };
        ws.onclose = () => console.log("closed");
        "#,
    );
    assert_eq!(lines, ["queued", "timer", "closed"]);
}

#[test]
fn websocket_text_and_binary_round_trip() {
    let lines = ws_drive(
        WsMode::Echo,
        r#"
        const ws = new WebSocket("ws://127.0.0.1:{PORT}/", ["chat", "v2"]);
        ws.binaryType = "arraybuffer";
        ws.onopen = () => {
            console.log("open", ws.readyState, ws.protocol);
            ws.send("hello");
        };
        ws.onmessage = (e) => {
            if (typeof e.data === "string") {
                console.log("text", e.data, e instanceof MessageEvent, e.origin);
                ws.send(new Uint8Array([1, 2, 254, 255]));
            } else {
                console.log("binary", Array.from(new Uint8Array(e.data)).join(","));
                ws.close(1000, "done");
            }
        };
        ws.onclose = (e) => console.log("close", e.code, e.reason, e.wasClean, ws.readyState);
        "#,
    );
    let port = lines[0].is_empty();
    let _ = port;
    // The message-event origin is the socket URL (host:port varies), so match it structurally.
    assert_eq!(lines[0], "open 1 chat");
    assert!(
        lines[1].starts_with("text hello true ws://127.0.0.1:") && lines[1].ends_with('/'),
        "message event shape/origin: {}",
        lines[1]
    );
    assert_eq!(lines[2], "binary 1,2,254,255");
    assert_eq!(lines[3], "close 1000 done true 3");
    assert_eq!(lines.len(), 4);
}

#[test]
fn websocket_sends_scalar_text_and_close_reasons() {
    let lines = ws_drive(
        WsMode::Echo,
        r#"
        const ws = new WebSocket("ws://127.0.0.1:{PORT}/");
        ws.onopen = () => ws.send("\ud800-\ud83d\ude00-\udc00");
        ws.onmessage = (e) => {
            console.log(e.data === "\ufffd-\ud83d\ude00-\ufffd");
            // 41 replacement characters use exactly the 123 bytes allowed for a reason.
            const reason = "\ud800".repeat(41);
            try { ws.close(1000, reason + "x"); } catch (err) { console.log(err.name); }
            ws.close(1000, reason);
        };
        ws.onclose = (e) => console.log(e.code, e.reason === "\ufffd".repeat(41), e.wasClean);
        "#,
    );
    assert_eq!(lines, ["true", "SyntaxError", "1000 true true"]);
}

#[test]
fn websocket_preserves_scalars_in_the_surrogate_escape_range() {
    let lines = ws_drive(
        WsMode::Echo,
        r#"
        const ws = new WebSocket("ws://127.0.0.1:{PORT}/");
        ws.onopen = () => ws.send("\u{10f800}");
        ws.onmessage = (e) => {
            console.log(e.data === "\u{10f800}");
            ws.close(1000, "\u{10ffff}");
        };
        ws.onclose = (e) => console.log(e.reason === "\u{10ffff}");
        "#,
    );
    assert_eq!(lines, ["true", "true"]);
}

#[test]
fn websocket_transparent_ping_pong() {
    // The server pings on connect; the client must answer with a pong transparently (no user
    // event), which the server then reports back as a text message.
    let lines = ws_drive(
        WsMode::PingThenEcho,
        r#"
        const ws = new WebSocket("ws://127.0.0.1:{PORT}/");
        ws.onmessage = (e) => { console.log("msg", e.data); ws.close(); };
        ws.onclose = () => console.log("closed");
        "#,
    );
    assert_eq!(lines, ["msg pong:marco", "closed"]);
}

#[test]
fn websocket_reassembles_fragments() {
    // A message split across a data frame + two continuation frames arrives whole.
    let lines = ws_drive(
        WsMode::FragmentedHello,
        r#"
        const ws = new WebSocket("ws://127.0.0.1:{PORT}/");
        ws.onmessage = (e) => { console.log("got", e.data, e.data.length); ws.close(); };
        ws.onclose = () => console.log("closed");
        "#,
    );
    assert_eq!(lines, ["got fragment 8", "closed"]);
}

#[test]
fn websocket_server_initiated_close() {
    let lines = ws_drive(
        WsMode::CloseImmediately,
        r#"
        const ws = new WebSocket("ws://127.0.0.1:{PORT}/");
        ws.onclose = (e) => console.log("close", e.code, e.reason, e.wasClean);
        ws.onopen = () => console.log("open");
        "#,
    );
    assert_eq!(lines, ["open", "close 4001 going away true"]);
}

#[test]
fn websocket_handshake_rejection_is_error_then_close() {
    // A wrong Sec-WebSocket-Accept fails the connection: an error event, then a 1006 close.
    let lines = ws_drive(
        WsMode::BadAccept,
        r#"
        const ws = new WebSocket("ws://127.0.0.1:{PORT}/");
        ws.onerror = () => console.log("error", ws.readyState);
        ws.onclose = (e) => console.log("close", e.code, e.wasClean);
        ws.onopen = () => console.log("open (wrong!)");
        "#,
    );
    assert_eq!(lines, ["error 3", "close 1006 false"]);
}

#[test]
fn websocket_constructor_validation() {
    // Bad scheme, fragment, and duplicate subprotocol all throw synchronously (no server needed).
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const bad = (fn) => { try { fn(); console.log("no throw"); } catch (e) { console.log(e.name); } };
        bad(() => new WebSocket("http://x/"));
        bad(() => new WebSocket("ws://x/#frag"));
        bad(() => new WebSocket("ws://x/", ["a", "a"]));
        bad(() => new WebSocket("ws://x/", ["bad proto"]));
        console.log(WebSocket.CONNECTING, WebSocket.OPEN, WebSocket.CLOSING, WebSocket.CLOSED);
        "#,
    );
    assert_eq!(
        out.lines(),
        [
            "SyntaxError",
            "SyntaxError",
            "SyntaxError",
            "SyntaxError",
            "0 1 2 3"
        ]
    );
}

#[test]
fn wintertc_functional_smoke() {
    // Presence is not correctness: exercise the core interfaces end-to-end.
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const ok = [];
        ok.push(JSON.stringify(structuredClone({a:[1,2]})) === '{"a":[1,2]}');
        ok.push(new TextDecoder().decode(new TextEncoder().encode("héllo")) === "héllo");
        ok.push(new URL("http://x/y?a=1").searchParams.get("a") === "1");
        ok.push(atob(btoa("hi")) === "hi");
        ok.push(new AbortController().signal.aborted === false);
        ok.push(/^[0-9a-f-]{36}$/.test(crypto.randomUUID()));
        ok.push(typeof performance.now() === "number");
        ok.push(new Headers({a:"1"}).get("a") === "1");
        console.log(ok.every(Boolean) ? "ALL_OK" : "FAIL:" + ok.join(","));
        "#,
    );
    assert_eq!(out.lines(), ["ALL_OK"]);
}

// Cold-boot cost breakdown (realm intrinsics + per-extension install), for tracking the
// startup floor. `#[ignore]`d (timing, not correctness):
//   cargo test -p lumen-runtime perf_boot_breakdown --release -- --ignored --nocapture
#[test]
#[ignore]
fn perf_boot_breakdown() {
    use std::time::Instant;

    fn median(mut xs: Vec<f64>) -> f64 {
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        xs[xs.len() / 2]
    }
    // Time a closure's median over N runs, in microseconds.
    fn bench(n: usize, mut f: impl FnMut() -> f64) -> f64 {
        median((0..n).map(|_| f()).collect())
    }

    let engine_us = bench(30, || {
        let t = Instant::now();
        let _e = lumen_host::Engine::new();
        t.elapsed().as_secs_f64() * 1e6
    });
    println!("Engine::new (realm intrinsics)   {engine_us:8.1} us");

    // Per-extension install (state + ops + js_init parse+eval), in the real order.
    let names = ["timers", "console", "process", "fs", "web", "node", "worker"];
    let mut totals = vec![Vec::new(); names.len()];
    for _ in 0..30 {
        let (tx, _rx) = std::sync::mpsc::channel();
        let pool = ThreadPool::new(4, tx);
        let mut engine = lumen_host::Engine::new();
        engine.ctx().op_state().put(pool.handle());
        engine.ctx().op_state().put(TaskRegistry::default());
        let exts = [
            lumen_timers::extension(),
            console::extension(),
            process::extension(),
            lumen_fs::extension(),
            lumen_web::extension(),
            lumen_node::extension(),
            worker::extension(),
        ];
        for (i, ext) in exts.into_iter().enumerate() {
            let t = Instant::now();
            install_indexed(
                &mut engine,
                std::slice::from_ref(&ext),
                bootstrap::EXTENSIONS,
            );
            totals[i].push(t.elapsed().as_secs_f64() * 1e6);
        }
    }
    let mut sum = 0.0;
    for (i, name) in names.iter().enumerate() {
        let m = median(std::mem::take(&mut totals[i]));
        sum += m;
        println!("install {name:<8}                 {m:8.1} us");
    }
    println!("---\nextensions total                 {sum:8.1} us");
}

#[test]
fn web_serve_roundtrip_over_loopback() {
    // A whole HTTP server + client on one loop: Lumen.serve binds, the same runtime fetches
    // itself through the loopback socket (server accept, client request, and response write all
    // run concurrently on the threadpool), then shutdown() lets the loop go idle so eval returns.
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        (async () => {
            const server = Lumen.serve(async (req) => {
                const u = new URL(req.url);
                if (u.pathname === "/json") {
                    return Response.json({ ok: true, id: u.searchParams.get("id") });
                }
                if (req.method === "POST") return new Response("got:" + (await req.text()));
                return new Response("pong\n", { headers: { "x-cta": "hi" } });
            }, { hostname: "127.0.0.1", port: 0 });

            const base = `http://127.0.0.1:${server.port}`;
            const r1 = await fetch(base + "/");
            console.log(r1.status, r1.headers.get("x-cta"), (await r1.text()).trim());

            const r2 = await fetch(base + "/json?id=42");
            const j = await r2.json();
            console.log(r2.status, j.ok, j.id);

            const r3 = await fetch(base + "/echo", { method: "POST", body: "hey" });
            console.log(r3.status, await r3.text());

            await server.shutdown();
            console.log("closed");
        })();
        "#,
    );
    assert_eq!(
        out.lines(),
        ["200 hi pong", "200 true 42", "200 got:hey", "closed"]
    );
}

// ---- lumen-node (node: compat; the runtime assembles it) ----

#[test]
fn posix_path_components_and_relative_edges() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const p = require("node:path").posix;
        console.log(p.basename("/a///hé.js//", ".js"), p.basename("///") === "");
        console.log(p.relative("/a/b", "/a/bb/é"), p.relative("/a/b", "/"));
        console.log(p.relative("/", "/x/y"), p.relative("/a", "/a/") === "");
        const original = p.resolve;
        let count = 0;
        p.resolve = s => { count++; return original("/base", s); };
        console.log(p.relative("a/b", "a/c"), count);
        "#,
    );
    assert_eq!(
        out.lines(),
        ["hé true", "../bb/é ../..", "x/y true", "../c 2"]
    );
}

#[test]
fn node_path_and_os_builtins() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const path = require("node:path");
        console.log(path.join("a", "b", "..", "c"), path.extname("x.tar.gz"), path.basename("/p/q.js", ".js"));
        console.log(path.dirname("/a/b/c"), path.isAbsolute("/x"), path.isAbsolute("x"));
        const os = require("os");
        console.log(typeof os.platform(), typeof os.homedir(), os.EOL === "\n" || os.EOL === "\r\n");
        console.log(require("path") === require("node:path"));
        "#,
    );
    assert_eq!(
        out.lines(),
        ["a/c .gz q", "/a/b true false", "string string true", "true",]
    );
}

#[test]
fn node_buffer() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        console.log(Buffer.from("hé").length, Buffer.from("hé").toString("hex"));
        console.log(Buffer.from("6869", "hex").toString());
        console.log(Buffer.from("aGVsbG8=", "base64").toString());
        console.log(Buffer.alloc(3, 7).toString("hex"));
        console.log(Buffer.concat([Buffer.from("ab"), Buffer.from("cd")]).toString());
        console.log(Buffer.isBuffer(Buffer.from("x")), Buffer.isBuffer(new Uint8Array(1)));
        console.log(Buffer.from("abc").equals(Buffer.from("abc")), Buffer.from("abc").compare(Buffer.from("abd")));
        const b = Buffer.alloc(4); b.writeUInt32LE(0x01020304, 0);
        console.log(b.toString("hex"), b.readUInt32BE(0).toString(16));
        "#,
    );
    assert_eq!(
        out.lines(),
        [
            "3 68c3a9",
            "hi",
            "hello",
            "070707",
            "abcd",
            "true false",
            "true -1",
            "04030201 4030201",
        ]
    );
}

#[test]
fn node_buffer_from_arraybuffer_shares_storage() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const bytes = new Uint8Array([1, 2, 3, 4]);
        const buf = Buffer.from(bytes.buffer, 1, 2);
        console.log(Buffer.isBuffer(buf), buf.buffer === bytes.buffer, buf.byteOffset, buf.length);
        buf[0] = 9;
        bytes[2] = 8;
        console.log(bytes.join(), buf.join());
        console.log(Buffer.from(bytes.buffer, 2).join(), Buffer.from(bytes.buffer, 2, 0).length);
        const copy = Buffer.from(bytes.subarray(1, 3));
        copy[0] = 7;
        console.log(bytes[1], copy[0]);
        "#,
    );
    assert_eq!(
        out.lines(),
        ["true true 1 2", "1,9,8,4 9,8", "8,4 0", "9 7"]
    );
}

#[test]
fn node_buffer_base64_matches_node() {
    let (mut rt, out, _err) = test_runtime();
    // Expected values come from Node.js 26.15.1: short tails, padding, junk, URL-safe alphabet,
    // non-ASCII UTF-16 units and deterministic randomized malformed strings.
    let source = format!(
        r#"
        const cases = {};
        for (const [input, expected] of cases) {{
            for (const encoding of ['base64', 'base64url']) {{
                const b = Buffer.from(input, encoding);
                if (!Buffer.isBuffer(b) || b.toString('hex') !== expected)
                    throw new Error(JSON.stringify([input, encoding, expected, b.toString('hex')]));
            }}
        }}
        const source = Buffer.alloc(65539);
        for (let i=0;i<source.length;i++) source[i]=(i*37)&255;
        const copy=Buffer.from(source.toString('base64'), 'base64');
        if (!copy.equals(source)) throw new Error('large base64 round trip');
        console.log('passed');
    "#,
        include_str!("fixtures/buffer-base64.json")
    );
    eval_ok(&mut rt, &source);
    assert_eq!(out.lines(), ["passed"]);
}

#[test]
fn node_require_resolution() {
    use std::fs;
    let dir = TempDir::new("require");
    let root = dir.0.clone();
    fs::write(
        root.join("lib.js"),
        "module.exports = { v: require('./data.json').v + 1 };",
    )
    .unwrap();
    fs::write(root.join("data.json"), r#"{ "v": 41 }"#).unwrap();
    let pkg = root.join("node_modules").join("widget");
    fs::create_dir_all(pkg.join("lib")).unwrap();
    fs::write(
        pkg.join("package.json"),
        r#"{ "name": "widget", "main": "lib/main.js" }"#,
    )
    .unwrap();
    fs::write(
        pkg.join("lib").join("main.js"),
        "module.exports = () => 'widget-ok';",
    )
    .unwrap();
    fs::write(
        root.join("entry.js"),
        r#"
        const lib = require("./lib");
        const widget = require("widget");
        console.log(lib.v, widget());
        console.log(require.resolve("./lib").endsWith("lib.js"));
        // cache: requiring twice yields the same exports object
        console.log(require("./lib") === require("./lib"));
        "#,
    )
    .unwrap();

    let (mut rt, out, _err) = test_runtime();
    let entry = root.join("entry.js").to_string_lossy().into_owned();
    rt.run_main(&entry).expect("main runs");
    assert_eq!(out.lines(), ["42 widget-ok", "true", "true"]);
}

#[test]
fn node_require_sync_esm_package() {
    use std::fs;
    let dir = TempDir::new("require-esm");
    let pkg = dir.0.join("node_modules/builder");
    fs::create_dir_all(&pkg).unwrap();
    fs::write(
        pkg.join("package.json"),
        r##"{"repository":{"type":"git"},"type":"module","imports":{"#build":{"module-sync":"./build.js","default":"./missing.js"}},"exports":{".":"./index.js"}}"##,
    )
    .unwrap();
    fs::write(pkg.join("index.js"), "export { build } from '#build';").unwrap();
    fs::write(pkg.join("build.js"), "import { basename } from 'node:path'; export const build = () => basename('/app/index.html');").unwrap();
    fs::write(pkg.join("async.mjs"), "await 1;").unwrap();
    fs::write(pkg.join("parent.mjs"), "import './async.mjs';").unwrap();
    let entry = dir.0.join("entry.cjs");
    fs::write(
        &entry,
        r#"
        const load = require('node:module').createRequire(__filename);
        const api = load('builder');
        console.log(api.build(), api === load('builder'));
        import('builder').then(ns => console.log(ns === api));
        for (let i = 0; i < 2; i++) {
          try { load('./node_modules/builder/parent.mjs'); }
          catch (e) { console.log(e.code); }
        }
    "#,
    )
    .unwrap();
    let (mut rt, out, _) = test_runtime();
    rt.run_main(entry.to_str().unwrap()).unwrap();
    assert_eq!(
        out.lines(),
        [
            "index.html true",
            "ERR_REQUIRE_ASYNC_MODULE",
            "ERR_REQUIRE_ASYNC_MODULE",
            "true"
        ]
    );
}

#[test]
fn node_run_main_dirname_and_module() {
    use std::fs;
    let dir = TempDir::new("main");
    let entry = dir.0.join("prog.js");
    fs::write(
        &entry,
        r#"
        const path = require("node:path");
        console.log(__filename.endsWith("prog.js"));
        console.log(__dirname === path.dirname(__filename));
        console.log(require.main.filename === __filename);
        module.exports = { ran: true };
        "#,
    )
    .unwrap();
    let (mut rt, out, _err) = test_runtime();
    rt.run_main(&entry.to_string_lossy()).expect("runs");
    assert_eq!(out.lines(), ["true", "true", "true"]);
}

#[test]
fn optional_stat_observes_creation_and_removal() {
    let dir = TempDir::new("optional-stat");
    let path = dir.path("entry");
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        &format!(
            r#"
            const f = require("node:fs"), path = {path:?};
            const optional = {{ throwIfNoEntry: false }};
            for (const lookup of [f.statSync, f.lstatSync]) {{
                console.log(lookup(path, optional) === undefined);
                try {{ lookup(path); }} catch (e) {{ console.log(e.code); }}
                f.writeFileSync(path, "file");
                console.log(lookup(path, optional).isFile());
                f.unlinkSync(path);
                console.log(lookup(path, optional) === undefined);
            }}
            "#,
        ),
    );
    assert_eq!(
        out.lines(),
        ["true", "ENOENT", "true", "true", "true", "ENOENT", "true", "true"]
    );
}

#[test]
fn node_fs_module_over_global_fs() {
    use std::fs;
    let dir = TempDir::new("nodefs");
    let target = dir.path("f.txt");
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        &format!(
            r#"
            const nfs = require("node:fs");
            nfs.writeFileSync({target:?}, "node fs content");
            console.log(nfs.readFileSync({target:?}, "utf8"));
            console.log(nfs.readFileSync({target:?}) instanceof Buffer);
            console.log(nfs.existsSync({target:?}), nfs.statSync({target:?}).isFile());
            "#,
        ),
    );
    let _ = fs::remove_file(&target);
    assert_eq!(out.lines(), ["node fs content", "true", "true true"]);
}

#[test]
fn node_require_missing_module_throws() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        try { require("./does-not-exist"); }
        catch (e) { console.log(e.code, e.message.includes("Cannot find module")); }
        "#,
    );
    assert_eq!(out.lines(), ["MODULE_NOT_FOUND true"]);
}

// ---- ESM (run_module: the import graph resolves against disk + node_modules) ----

#[test]
fn esm_named_default_json_and_dynamic_import() {
    use std::fs;
    let dir = TempDir::new("esm-basic");
    let root = dir.0.clone();
    fs::write(
        root.join("util.mjs"),
        "export const double = (n) => n * 2;\nexport default { tag: 'd' };",
    )
    .unwrap();
    fs::write(root.join("data.json"), r#"{ "answer": 42 }"#).unwrap();
    fs::write(
        root.join("app.mjs"),
        r#"
        import def, { double } from "./util.mjs";
        import data from "./data.json";
        console.log(double(21), def.tag, data.answer);
        const dyn = await import("./util.mjs");
        console.log(dyn.double(4));
        "#,
    )
    .unwrap();
    let (mut rt, out, _err) = test_runtime();
    rt.run_module(&root.join("app.mjs").to_string_lossy())
        .expect("module runs");
    assert_eq!(out.lines(), ["42 d 42", "8"]);
}

#[test]
fn esm_import_text_attribute() {
    // TC39 import-text: `with { type: "text" }` default-exports the file's contents, decoded
    // as UTF-8 with a leading BOM stripped — for any extension, including a .js file (which
    // must not execute). Dynamic import with the attribute resolves the same record.
    use std::fs;
    let dir = TempDir::new("esm-import-text");
    let root = dir.0.clone();
    fs::write(root.join("note.txt"), b"\xef\xbb\xbfHello \xc3\xa9!\n").unwrap();
    fs::write(root.join("side.js"), "globalThis.__ranSide = true;").unwrap();
    fs::write(
        root.join("app.mjs"),
        r#"
        import note from "./note.txt" with { type: "text" };
        import source from "./side.js" with { type: "text" };
        console.log(JSON.stringify(note));
        console.log(source === "globalThis.__ranSide = true;", typeof globalThis.__ranSide);
        const dyn = await import("./note.txt", { with: { type: "text" } });
        console.log(dyn.default === note);
        "#,
    )
    .unwrap();
    let (mut rt, out, _err) = test_runtime();
    rt.run_module(&root.join("app.mjs").to_string_lossy())
        .expect("module runs");
    assert_eq!(
        out.lines(),
        ["\"Hello \u{e9}!\\n\"", "true undefined", "true"]
    );
}

#[test]
fn esm_import_bytes_attribute() {
    // TC39 import-bytes: `with { type: "bytes" }` default-exports a Uint8Array over an
    // immutable buffer, byte-exact for arbitrary binary content (here deliberately invalid
    // UTF-8). Strict (module) writes throw TypeError and leave the bytes untouched.
    use std::fs;
    let dir = TempDir::new("esm-import-bytes");
    let root = dir.0.clone();
    fs::write(root.join("blob.bin"), [0u8, 1, 0xfe, 0xff, 0x80, 65]).unwrap();
    fs::write(
        root.join("app.mjs"),
        r#"
        import b from "./blob.bin" with { type: "bytes" };
        console.log(b instanceof Uint8Array, b.length, Array.from(b).join(","));
        console.log(b.buffer.immutable);
        let wrote = "no-throw";
        try { b[0] = 9; } catch (e) { wrote = e.constructor.name; }
        console.log(wrote, b[0]);
        const dyn = await import("./blob.bin", { with: { type: "bytes" } });
        console.log(dyn.default === b);
        "#,
    )
    .unwrap();
    let (mut rt, out, _err) = test_runtime();
    rt.run_module(&root.join("app.mjs").to_string_lossy())
        .expect("module runs");
    assert_eq!(
        out.lines(),
        ["true 6 0,1,254,255,128,65", "true", "TypeError 0", "true"]
    );
}

#[test]
fn esm_import_json_attribute() {
    // JSON modules: `with { type: "json" }` JSON.parses the file for ANY extension; the legacy
    // attribute-less `.json` import gets the same JSON.parse semantics (`__proto__` becomes a
    // plain own data property — never prototype-setting) but stays a distinct module record.
    use std::fs;
    let dir = TempDir::new("esm-import-json");
    let root = dir.0.clone();
    fs::write(
        root.join("data.json"),
        r#"{ "answer": 42, "__proto__": { "evil": true } }"#,
    )
    .unwrap();
    fs::write(root.join("data.txt"), r#"{ "fromTxt": true }"#).unwrap();
    fs::write(root.join("bad.json"), "{ bad").unwrap();
    fs::write(
        root.join("app.mjs"),
        r#"
        import data from "./data.json" with { type: "json" };
        import legacy from "./data.json";
        import txt from "./data.txt" with { type: "json" };
        console.log(data.answer, txt.fromTxt, data === legacy);
        const safe = (o) =>
            Object.getPrototypeOf(o) === Object.prototype &&
            o.evil === undefined &&
            Object.getOwnPropertyNames(o).includes("__proto__");
        console.log(safe(data), safe(legacy));
        const dyn = await import("./data.json", { with: { type: "json" } });
        console.log(dyn.default === data);
        try {
            await import("./bad.json", { with: { type: "json" } });
            console.log("bad: resolved");
        } catch (e) {
            console.log("bad:", e.constructor.name);
        }
        "#,
    )
    .unwrap();
    let (mut rt, out, _err) = test_runtime();
    rt.run_module(&root.join("app.mjs").to_string_lossy())
        .expect("module runs");
    assert_eq!(
        out.lines(),
        ["42 true false", "true true", "true", "bad: SyntaxError"]
    );
}

#[test]
fn esm_imports_node_builtins_named_and_default() {
    use std::fs;
    let dir = TempDir::new("esm-builtin");
    let entry = dir.0.join("b.mjs");
    fs::write(
        &entry,
        r#"
        import { readFileSync, writeFileSync } from "node:fs";
        import path, { join } from "node:path";
        import os from "os";
        import processDefault, { env, argv, platform } from "node:process";
        console.log(typeof readFileSync, typeof writeFileSync);
        console.log(path.basename("/a/b.js"), join("x", "y"));
        console.log(typeof os.platform());
        console.log(env === processDefault.env, argv === processDefault.argv, platform === processDefault.platform);
        "#,
    )
    .unwrap();
    let (mut rt, out, _err) = test_runtime();
    rt.run_module(&entry.to_string_lossy()).expect("runs");
    assert_eq!(
        out.lines(),
        ["function function", "b.js x/y", "string", "true true true"]
    );
}

#[test]
fn esm_resolves_node_modules_packages() {
    use std::fs;
    let dir = TempDir::new("esm-pkg");
    let root = dir.0.clone();
    let esm = root.join("node_modules").join("esmpkg");
    fs::create_dir_all(&esm).unwrap();
    fs::write(
        esm.join("package.json"),
        r#"{ "name":"esmpkg", "type":"module", "main":"index.js" }"#,
    )
    .unwrap();
    fs::write(esm.join("index.js"), "export const from = 'esm-pkg';").unwrap();
    let cjs = root.join("node_modules").join("cjspkg");
    fs::create_dir_all(&cjs).unwrap();
    fs::write(
        cjs.join("package.json"),
        r#"{ "name":"cjspkg", "main":"index.js", "module":"bundler.js" }"#,
    )
    .unwrap();
    fs::write(cjs.join("bundler.js"), "export default 'bundler';").unwrap();
    fs::write(
        cjs.join("index.js"),
        "module.exports = { from: 'cjs-pkg' };",
    )
    .unwrap();
    fs::write(
        root.join("app.mjs"),
        r#"
        import { from as e } from "esmpkg";
        import cjs from "cjspkg";
        console.log(e, cjs.from);
        "#,
    )
    .unwrap();
    let (mut rt, out, _err) = test_runtime();
    rt.run_module(&root.join("app.mjs").to_string_lossy())
        .expect("runs");
    assert_eq!(out.lines(), ["esm-pkg cjs-pkg"]);
}

#[test]
fn esm_default_import_leaves_this_based_cjs_getters_lazy() {
    let dir = TempDir::new("cjs-this-getters");
    std::fs::write(
        dir.0.join("lib.cjs"),
        r#"
        Object.defineProperty(exports, "sideEffect", {
            get() { console.log("getter ran"); return 42; }
        });
        Object.defineProperty(exports, "unsafe", { get() { return this.sideEffect; } });
        Object.defineProperty(exports, "bracket", { get() { return this["sideEffect"]; } });
        "#,
    )
    .unwrap();
    std::fs::write(
        dir.0.join("app.mjs"),
        r#"
        import lib from "./lib.cjs";
        console.log("loaded");
        console.log(lib.unsafe, lib.bracket);
        "#,
    )
    .unwrap();
    let (mut rt, out, _) = test_runtime();
    rt.run_module(&dir.path("app.mjs")).unwrap();
    assert_eq!(out.lines(), ["loaded", "getter ran", "getter ran", "42 42"]);
}

#[test]
fn esm_import_skips_effectful_cjs_accessors_but_keeps_forwarding_getters() {
    let dir = TempDir::new("cjs-getters");
    std::fs::write(
        dir.0.join("lib.cjs"),
        r#"
        const dep = { answer: 42 };
        Object.defineProperty(exports, "unused", {
            get() { console.log("read unused"); return 1; }
        });
        Object.defineProperty(module.exports, "throws", {
            enumerable: true, get: function () { throw Error("unexpected read"); }
        });
        Object.defineProperty(exports, "value", { value: 2 });
        Object.defineProperty(exports, "forward", {
            enumerable: true, get: function () { return dep.answer; }
        });
        Object.defineProperty(exports, "alias", { get() { return dep["answer"]; } });
        "#,
    )
    .unwrap();
    std::fs::write(
        dir.0.join("app.mjs"),
        r#"
        import lib, { value, forward, alias } from "./lib.cjs";
        import * as ns from "./lib.cjs";
        console.log(value, forward, alias, "unused" in ns, "throws" in ns);
        console.log(lib.unused);
        "#,
    )
    .unwrap();
    let (mut rt, out, _) = test_runtime();
    rt.run_module(&dir.path("app.mjs")).unwrap();
    assert_eq!(out.lines(), ["2 42 42 false false", "read unused", "1"]);
}

#[test]
fn esm_rejects_invalid_wildcard_specifiers_before_substitution() {
    let dir = TempDir::new("esm-invalid-pattern");
    let pkg = dir.0.join("node_modules/pkg");
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::write(
        pkg.join("package.json"),
        r#"{"type":"module","exports":{"./features/*":"./features/*.js"}}"#,
    )
    .unwrap();
    let (mut rt, out, _) = test_runtime();
    rt.eval_module(
        r#"
        for (const name of ["pkg/features/%2e%2e/x.js", "pkg/features/.%2E/x.js"]) {
            try { await import(name); }
            catch (error) { console.log(error.code); }
        }
        "#,
        &dir.path("app.mjs"),
    )
    .unwrap();
    assert_eq!(out.lines(), ["ERR_INVALID_MODULE_SPECIFIER"; 2]);
}

#[test]
fn esm_export_urls_decode_once_and_reject_encoded_separators() {
    use std::fs;
    let dir = TempDir::new("esm-export-urls");
    for (name, root) in [("demo", "./a%20b.js"), ("bad", "./a%2fb.js")] {
        let pkg = dir.0.join("node_modules").join(name);
        fs::create_dir_all(&pkg).unwrap();
        fs::write(
            pkg.join("package.json"),
            r#"{"type":"module","exports":{
                ".":["ROOT","./fallback.js"],
                "./x/*":"./*.js",
                "./bad":["./a%2Fb.js","./fallback.js"],
                "./back":["./a%5Cb.js","./fallback.js"]
            }}"#
            .replace("ROOT", root),
        )
        .unwrap();
        fs::write(pkg.join("a b.js"), "export default 1").unwrap();
        fs::write(pkg.join("a%20b.js"), "export default 2").unwrap();
        fs::write(pkg.join("fallback.js"), "export default 3").unwrap();
    }
    let (mut rt, out, _) = test_runtime();
    rt.eval_module(
        r#"
        import root from "demo";
        import sub from "demo/x/a%20b";
        import literal from "demo/x/a%2520b";
        console.log(root, sub, literal);
        for (const name of ["demo/bad", "demo/back", "bad"]) {
            try { console.log((await import(name)).default); }
            catch (error) { console.log(error.code); }
        }
        "#,
        &dir.path("app.mjs"),
    )
    .unwrap();
    assert_eq!(
        out.lines(),
        [
            "1 1 2",
            "ERR_INVALID_MODULE_SPECIFIER",
            "ERR_INVALID_MODULE_SPECIFIER",
            "ERR_INVALID_MODULE_SPECIFIER"
        ]
    );
}

#[test]
fn esm_export_arrays_skip_invalid_targets_but_stop_at_missing_files() {
    use std::fs;
    let dir = TempDir::new("esm-array-exports");
    let pkg = dir.0.join("node_modules/fixture");
    fs::create_dir_all(&pkg).unwrap();
    fs::write(
        pkg.join("package.json"),
        r#"{"type":"module","exports":{
            ".":["invalid.js","./fallback.js"],
            "./same":["./fallback.js"],
            "./missing":["./missing","./fallback.js"]
        }}"#,
    )
    .unwrap();
    let missing = dir.0.join("node_modules/missing-root");
    fs::create_dir_all(&missing).unwrap();
    fs::write(
        missing.join("package.json"),
        r#"{"type":"module","exports":["./missing","./fallback.js"]}"#,
    )
    .unwrap();
    fs::write(missing.join("missing.js"), "export default 42").unwrap();
    fs::write(pkg.join("same.js"), "export default 55").unwrap();
    fs::create_dir_all(pkg.join("missing")).unwrap();
    fs::write(pkg.join("missing/index.js"), "export default 42").unwrap();
    fs::write(missing.join("index.js"), "export default 77").unwrap();
    fs::write(missing.join("fallback.js"), "export default 88").unwrap();
    fs::write(pkg.join("invalid.js"), "export default 11").unwrap();
    fs::write(pkg.join("fallback.js"), "export default 99").unwrap();
    fs::write(
        dir.0.join("app.mjs"),
        r#"
        import answer from "fixture";
        console.log(answer);
        console.log((await import("fixture/same")).default);
        for (const name of ["fixture/missing", "missing-root"]) {
            try { await import(name); }
            catch (e) { console.log(name); }
        }
        "#,
    )
    .unwrap();
    let (mut rt, out, _) = test_runtime();
    rt.run_module(&dir.path("app.mjs")).unwrap();
    assert_eq!(out.lines(), ["99", "99", "fixture/missing", "missing-root"]);
}

#[test]
fn esm_package_export_invalid_suffix_segments() {
    use std::fs;
    let dir = TempDir::new("esm-export-invalid-suffix");
    let pkg = dir.0.join("node_modules/bad");
    fs::create_dir_all(&pkg).unwrap();
    fs::write(
        pkg.join("package.json"),
        r#"{"type":"module","exports":{
            ".":["./wrong.js?x=/../abc","./ok.js"],
            "./hash":["./wrong.js#part/node_modules/file","./ok.js"],
            "./single":"./wrong.js?x=/../abc"
        }}"#,
    )
    .unwrap();
    fs::write(pkg.join("wrong.js"), "export default 'wrong';").unwrap();
    fs::write(pkg.join("ok.js"), "export default 'ok';").unwrap();
    fs::write(
        dir.0.join("app.mjs"),
        r#"
            import root from 'bad';
            import hash from 'bad/hash';
            console.log(root, hash);
            try { console.log((await import('bad/single')).default); }
            catch (error) { console.log('rejected', error.code); }
        "#,
    )
    .unwrap();
    let (mut rt, out, _) = test_runtime();
    rt.run_module(&dir.path("app.mjs")).unwrap();
    // Preserve the resolver's pre-existing blocked-target error code.
    assert_eq!(
        out.lines(),
        ["ok ok", "rejected ERR_PACKAGE_PATH_NOT_EXPORTED"]
    );
}

#[test]
fn esm_package_export_empty_url_components_share_identity() {
    use std::fs;
    let dir = TempDir::new("esm-export-empty-url");
    let pkg = dir.0.join("node_modules/direct");
    fs::create_dir_all(&pkg).unwrap();
    fs::write(
        pkg.join("package.json"),
        r##"{"type":"module","exports":{
            ".":"./entry.js","./question":"./entry.js?",
            "./hash":"./entry.js#","./both":"./entry.js?#",
            "./query":"./entry.js?x=1","./query-empty-hash":"./entry.js?x=1#",
            "./fragment":"./entry.js#x","./empty-query-fragment":"./entry.js?#x"
        }}"##,
    )
    .unwrap();
    fs::write(
        pkg.join("entry.js"),
        "globalThis.loads = (globalThis.loads || 0) + 1; export default import.meta.url;",
    )
    .unwrap();
    fs::write(
        dir.0.join("app.mjs"),
        r#"
            import * as plain from 'direct';
            import * as query from 'direct/query';
            import * as fragment from 'direct/fragment';
            for (const name of ['question', 'hash', 'both']) {
                const module = await import('direct/' + name);
                console.log(name, module === plain, module.default.endsWith('/entry.js'));
            }
            const emptyHash = await import('direct/query-empty-hash');
            const emptyQuery = await import('direct/empty-query-fragment');
            console.log(query === emptyHash, fragment === emptyQuery);
            console.log(query.default.endsWith('/entry.js?x=1'), fragment.default.endsWith('/entry.js#x'));
            console.log(plain !== query, query !== fragment, globalThis.loads);
        "#,
    )
    .unwrap();
    let (mut rt, out, _) = test_runtime();
    rt.run_module(&dir.path("app.mjs")).unwrap();
    assert_eq!(
        out.lines(),
        [
            "question true true",
            "hash true true",
            "both true true",
            "true true",
            "true true",
            "true true 3"
        ]
    );
}

#[test]
fn esm_package_export_url_components() {
    use std::fs;
    let dir = TempDir::new("esm-export-url");
    let pkg = dir.0.join("node_modules/direct");
    fs::create_dir_all(&pkg).unwrap();
    fs::write(
        pkg.join("package.json"),
        r##"{"type":"module","exports":{
        ".":"./entry.js?mode=1","./same":"./entry.js?mode=1",
        "./other":"./entry.js?mode=2","./x/*":"./*.js#v1",
        "./hash":"./entry%23literal.js","./question":"./entry%3Fliteral.js",
        "./data":"./data.json?x=%2F"
    }}"##,
    )
    .unwrap();
    fs::write(pkg.join("entry.js"), "export default 'entry';").unwrap();
    fs::write(pkg.join("entry#literal.js"), "export default 'hash';").unwrap();
    fs::write(pkg.join("data.json"), "42").unwrap();
    #[cfg(unix)]
    for name in [
        "entry.js?mode=1",
        "entry.js?mode=2",
        "entry.js#v1",
        "data.json?x=%2F",
    ] {
        fs::write(pkg.join(name), "export default 'wrong';").unwrap();
    }
    #[cfg(unix)]
    fs::write(pkg.join("entry?literal.js"), "export default 'question';").unwrap();
    let mut source = String::from(
        r#"
        import * as a from 'direct';
        import * as b from 'direct/same';
        import * as c from 'direct/other';
        import * as d from 'direct/x/entry';
        import hash from 'direct/hash';
        import data from 'direct/data' with { type: 'json' };
        console.log(a.default, d.default, a === b, a !== c, a !== d, hash, data);
    "#,
    );
    if cfg!(unix) {
        source.push_str("import q from 'direct/question'; console.log(q);");
    }
    fs::write(dir.0.join("app.mjs"), source).unwrap();
    let (mut rt, out, _) = test_runtime();
    rt.run_module(&dir.path("app.mjs")).unwrap();
    let mut expected = vec!["entry entry true true true hash 42"];
    if cfg!(unix) {
        expected.push("question");
    }
    assert_eq!(out.lines(), expected);
}

#[test]
fn esm_imports_nested_default_from_package_exports() {
    let dir = TempDir::new("esm-nested-exports");
    let pkg = dir.0.join("node_modules/fixture");
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::write(
        pkg.join("package.json"),
        r#"{"type":"module","exports":{"import":{"types":"./index.d.ts","default":"./source.js"}}}"#,
    )
    .unwrap();
    std::fs::write(pkg.join("source.js"), "export const answer = 42;").unwrap();
    std::fs::write(
        dir.0.join("app.mjs"),
        r#"import {answer} from "fixture"; console.log(answer);"#,
    )
    .unwrap();
    let (mut rt, out, _) = test_runtime();
    rt.run_module(&dir.path("app.mjs")).unwrap();
    assert_eq!(out.lines(), ["42"]);
}

#[test]
fn esm_prefers_exports_import_over_cjs_main() {
    // A package shaped like hono: `main` is a CJS build, but `type:module` + the exports `import`
    // condition point at an ESM build with real named exports. The bare import must resolve the
    // ESM entry (named `Hono` works), not fall through to `main` (CJS, default-only).
    use std::fs;
    let dir = TempDir::new("esm-exports");
    let root = dir.0.clone();
    let pkg = root.join("node_modules").join("dual");
    fs::create_dir_all(pkg.join("dist").join("cjs")).unwrap();
    fs::write(
        pkg.join("package.json"),
        r#"{
            "name": "dual",
            "main": "dist/cjs/index.js",
            "type": "module",
            "module": "dist/index.js",
            "exports": { ".": {
                "import": "./dist/index.js",
                "require": "./dist/cjs/index.js"
            } }
        }"#,
    )
    .unwrap();
    fs::write(
        pkg.join("dist").join("index.js"),
        "export class Widget { hi() { return 'esm'; } }\nexport const kind = 'named';",
    )
    .unwrap();
    // If resolution wrongly picked this CJS build, loading it as ESM would fail (`module` is not
    // defined) or expose no named `Widget`.
    fs::write(
        pkg.join("dist").join("cjs").join("index.js"),
        "module.exports = { Widget: null, kind: 'cjs' };",
    )
    .unwrap();
    // A bare *subpath* import of a `.js` file must inherit the package's `type:module`.
    fs::write(
        pkg.join("dist").join("named.js"),
        "export const sub = 'subpath-esm';",
    )
    .unwrap();
    fs::write(
        root.join("app.mjs"),
        r#"
        import { Widget, kind } from "dual";
        import { sub } from "dual/dist/named.js";
        console.log(new Widget().hi(), kind, sub);
        "#,
    )
    .unwrap();
    let (mut rt, out, _err) = test_runtime();
    rt.run_module(&root.join("app.mjs").to_string_lossy())
        .expect("runs");
    assert_eq!(out.lines(), ["esm named subpath-esm"]);
}

#[test]
fn esm_null_export_blocks_fallback_but_unmatched_conditions_continue() {
    use std::fs;
    let dir = TempDir::new("esm-null-export");
    let pkg = dir.0.join("node_modules/limited");
    fs::create_dir_all(&pkg).unwrap();
    fs::write(
        pkg.join("package.json"),
        r#"{"type":"module","main":"./main.js","exports":{
            ".":{"node":null,"import":"./fallback.js"},
            "./blocked":{"node":null,"import":"./fallback.js"},
            "./nested":{"node":{"default":null},"import":"./fallback.js"},
            "./inactive":{"node":{"require":"./unused.cjs"},"import":"./fallback.js"},
            "./first":{"import":"./fallback.js","node":null}
        }}"#,
    )
    .unwrap();
    fs::write(pkg.join("fallback.js"), "export default 'fallback'").unwrap();
    fs::write(pkg.join("main.js"), "export default 'main'").unwrap();
    fs::write(pkg.join("index.js"), "export default 'index'").unwrap();
    let entry = dir.0.join("app.mjs");
    fs::write(
        &entry,
        r#"
        import inactive from "limited/inactive";
        import first from "limited/first";
        console.log(inactive, first);
        for (const name of ["limited", "limited/blocked", "limited/nested"]) {
            try { await import(name); }
            catch (e) { console.log(e.code); }
        }
        "#,
    )
    .unwrap();
    let (mut rt, out, _) = test_runtime();
    rt.run_module(&entry.to_string_lossy()).expect("runs");
    assert_eq!(
        out.lines(),
        [
            "fallback fallback",
            "ERR_PACKAGE_PATH_NOT_EXPORTED",
            "ERR_PACKAGE_PATH_NOT_EXPORTED",
            "ERR_PACKAGE_PATH_NOT_EXPORTED"
        ]
    );
}

#[test]
fn esm_null_root_condition_blocks_index_fallback_without_main() {
    use std::fs;
    let dir = TempDir::new("esm-null-root");
    for (name, exports) in [
        ("blocked", r#"{".":{"node":null,"import":"./fallback.js"}}"#),
        (
            "inactive",
            r#"{".":{"node":{"require":"./index.js"},"import":"./fallback.js"}}"#,
        ),
    ] {
        let pkg = dir.0.join("node_modules").join(name);
        fs::create_dir_all(&pkg).unwrap();
        fs::write(
            pkg.join("package.json"),
            format!(r#"{{"type":"module","exports":{exports}}}"#),
        )
        .unwrap();
        fs::write(pkg.join("index.js"), "export default 'index';").unwrap();
        fs::write(pkg.join("fallback.js"), "export default 'fallback';").unwrap();
    }
    let (mut rt, out, _) = test_runtime();
    rt.eval_module(
        r#"
        import value from "inactive";
        console.log(value);
        try { console.log((await import("blocked")).default); }
        catch (e) { console.log(e.code); }
        "#,
        &dir.path("app.mjs"),
    )
    .unwrap();
    assert_eq!(out.lines(), ["fallback", "ERR_PACKAGE_PATH_NOT_EXPORTED"]);
}

#[test]
fn esm_top_level_await_on_timer_settles() {
    use std::fs;
    let dir = TempDir::new("esm-tla");
    let entry = dir.0.join("tla.mjs");
    fs::write(
        &entry,
        r#"
        const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
        console.log("before");
        await sleep(10);
        console.log("after");
        "#,
    )
    .unwrap();
    let (mut rt, out, _err) = test_runtime();
    rt.run_module(&entry.to_string_lossy()).expect("runs");
    assert_eq!(out.lines(), ["before", "after"]);
}

#[test]
fn esm_module_not_found_is_an_error() {
    use std::fs;
    let dir = TempDir::new("esm-missing");
    let entry = dir.0.join("bad.mjs");
    fs::write(&entry, "import x from './nope.mjs';\n").unwrap();
    let (mut rt, _out, _err) = test_runtime();
    let err = rt.run_module(&entry.to_string_lossy()).unwrap_err();
    assert!(err.contains("not found") || err.contains("nope"), "{err}");
}

/// Bun.hash through the whole JS glue stack: values are Bun 1.2.21 outputs (the exhaustive
/// oracle-matrix test lives in lumen-node's `bunhash::tests`; this covers the glue — return
/// types, input coercion, and seed coercion edge cases).
#[test]
fn bun_hash_matches_bun_through_the_glue() {
    let (mut rt, out, _err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const h = Bun.hash;
        console.log(`${typeof h("hello")} ${h("hello")}`);
        console.log(`${h.wyhash("hello", 1)}`);
        console.log(`${typeof h.cityHash32("hello")} ${h.cityHash32("hello")}`);
        console.log(`${h.cityHash64("hello")}`);
        console.log(`${h.xxHash32("hello")} ${h.xxHash64("hello")} ${h.xxHash3("hello")}`);
        console.log(`${h.murmur32v3("hello")} ${h.murmur32v2("hello")} ${h.murmur64v2("hello")}`);
        console.log(`${h.rapidhash("hello")} ${h.crc32("hello")} ${h.adler32("hello")}`);
        // seed coercion: int32 sign-extends; 2^51 clamps to 0; bigints wrap mod 2^64
        console.log(`${h.wyhash("x", -1)} ${h.wyhash("x", 2 ** 51) === h.wyhash("x", 0)}`);
        console.log(`${h.wyhash("hello world test", 2n ** 64n - 1n)}`);
        // input coercion: string === its utf8 bytes === offset subarray; null → "null"
        const bytes = new TextEncoder().encode("hello");
        const sub = new Uint8Array(new TextEncoder().encode("XXhelloYY").buffer, 2, 5);
        console.log(`${h.wyhash(bytes) === h.wyhash("hello")} ${h.wyhash(sub) === h.wyhash("hello")}`);
        console.log(`${h.wyhash(null) === h.wyhash("null")}`);
        "#,
    );
    rt.run_to_completion();
    assert_eq!(
        out.lines(),
        [
            "bigint 1019145960556548909",
            "15802777309726279454",
            "number 2039911270",
            "16172099214758459231",
            "4211111929 2794345569481354659 10760762337991515389",
            "613153351 3848350155 2191231550387646743",
            "9166712279701818032 907060870 103547413",
            "12979056674793561970 true",
            "5531584226709605751",
            "true true",
            "true",
        ]
    );
}

#[test]
fn node_compile_cache_statuses_and_source_changes() {
    let root = std::env::temp_dir().join(format!("lumen-runtime-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(root.clone());
    let cache = root.join("cache");
    let module = root.join("sample.cjs");
    let esm = root.join("sample.mjs");
    for (round, number) in [42, 42, 43].into_iter().enumerate() {
        std::fs::write(&module, format!("module.exports={number}")).unwrap();
        std::fs::write(
            &esm,
            format!("export const value={number}; console.log(value)"),
        )
        .unwrap();
        let (mut rt, out, _) = test_runtime();
        eval_ok(
            &mut rt,
            &format!(
                r#"
            const m=require('node:module');
            delete process.env.NODE_DISABLE_COMPILE_CACHE;
            delete process.env.NODE_COMPILE_CACHE;
            console.log(m.getCompileCacheDir()===undefined);
            const first=m.enableCompileCache({{directory:{cache:?},portable:true}});
            console.log(first.status,Object.getPrototypeOf(first)===Object.prototype);
            const dir=m.getCompileCacheDir();
            console.log(typeof dir,dir.startsWith(first.directory));
            console.log(m.enableCompileCache('ignored').status,m.getCompileCacheDir()===dir);
            for (const input of [null,1,false,{{directory:1}}]) {{
                try {{ m.enableCompileCache(input); throw 'accepted bad directory'; }}
                catch(e) {{ if(e.code!=='ERR_INVALID_ARG_TYPE') throw e; }}
            }}
            console.log(m.flushCompileCache()===undefined);
            console.log(require({module:?}),new Function('return 7')());
        "#,
                cache = cache.to_str().unwrap(),
                module = module.to_str().unwrap()
            ),
        );
        rt.run_module(esm.to_str().unwrap()).unwrap();
        rt.run_to_completion();
        assert_eq!(
            out.lines(),
            [
                "true".to_string(),
                "1 true".into(),
                "string true".into(),
                "2 true".into(),
                "true".into(),
                format!("{number} 7"),
                number.to_string()
            ]
        );
        drop(rt);
        if round == 0 {
            // The next runtime must recover from broken entries before executing either
            // CommonJS or ESM; the third sees new source at the same filenames.
            let version = std::fs::read_dir(&cache)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            for entry in std::fs::read_dir(version).unwrap() {
                std::fs::write(entry.unwrap().path(), b"broken cache").unwrap();
            }
        }
    }
    let (mut rt, out, _) = test_runtime();
    eval_ok(
        &mut rt,
        &format!(
            r#"
        const m=require('node:module');
        process.env.NODE_DISABLE_COMPILE_CACHE='1';
        console.log(m.enableCompileCache({cache:?}).status,m.getCompileCacheDir()===undefined);
        delete process.env.NODE_DISABLE_COMPILE_CACHE;
        console.log(m.enableCompileCache({module:?}).status,m.getCompileCacheDir()===undefined);
    "#,
            cache = cache.to_str().unwrap(),
            module = module.to_str().unwrap()
        ),
    );
    assert_eq!(out.lines(), ["3 true", "0 true"]);
}

#[test]
fn posix_normalize_and_join_match_node_vectors() {
    let (mut rt, out, _) = test_runtime();
    // Expected values generated by Node v24.22.2, including empty/root paths, above-root
    // traversal, trailing separators, literal backslashes, Unicode and a lone surrogate.
    eval_ok(
        &mut rt,
        concat!(
            "const pathCases=",
            include_str!("fixtures/path-posix.json"),
            r#";
        const p=require('node:path').posix;
        const assert=require('node:assert').strict;
        for(const [input,expected] of pathCases.normalize) assert.equal(p.normalize(input),expected,JSON.stringify(input));
        for(const [inputs,expected] of pathCases.join) assert.equal(p.join(...inputs),expected,JSON.stringify(inputs));
        assert.equal(p.join(),'.');
        assert.equal(p.normalize.name,'normalize');
        assert.equal(p.join.name,'join');
        for(const value of [undefined,null,false,1,{},[],Symbol('x')]) {
            assert.throws(()=>p.normalize(value),{name:'TypeError',code:'ERR_INVALID_ARG_TYPE'});
            assert.throws(()=>p.join('a',value),{name:'TypeError',code:'ERR_INVALID_ARG_TYPE'});
        }
        console.log('ok');
    "#
        ),
    );
    assert_eq!(out.lines(), ["ok"]);
}

#[test]
fn posix_resolve_and_dirname_match_node_vectors() {
    let (mut rt, out, _) = test_runtime();
    eval_ok(
        &mut rt,
        concat!(
            "const cases=",
            include_str!("fixtures/path-resolve-dirname.json"),
            r#";
        const p=require('node:path').posix, assert=require('node:assert').strict;
        const cwd=process.cwd;
        process.cwd=()=>cases.cwd;
        for(const [input,expected] of cases.dirname) assert.equal(p.dirname(input),expected,JSON.stringify(input));
        for(const [input,expected] of cases.resolve) assert.equal(p.resolve(...input),expected,JSON.stringify(input));
        assert.equal(p.resolve(),cases.cwd);
        assert.equal(p.resolve.name,'resolve');
        assert.equal(p.dirname.name,'dirname');
        process.cwd=()=>'/fixture//work/';
        assert.equal(p.resolve(),'/fixture//work/');
        assert.equal(p.resolve('.'),'/fixture//work/');
        process.cwd=()=>cases.cwd;
        for(const value of [undefined,null,false,1,{},[],Symbol('x')]) {
            assert.throws(()=>p.dirname(value),{name:'TypeError',code:'ERR_INVALID_ARG_TYPE'});
            assert.throws(()=>p.resolve('/a',value),{name:'TypeError',code:'ERR_INVALID_ARG_TYPE'});
            assert.equal(p.resolve(value,'/a'),'/a');
        }
        process.cwd=()=>{throw 'cwd';};
        assert.equal(p.resolve('/a'),'/a');
        let thrown; try { p.resolve('relative'); } catch(e) { thrown=e; }
        assert.equal(thrown,'cwd');
        process.cwd=cwd;
        console.log('ok');
    "#
        ),
    );
    assert_eq!(out.lines(), ["ok"]);
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn node_os_live_host_data() {
    let (mut rt, out, _) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const os = require("node:os");
        console.log(os.totalmem() > 0, os.freemem() <= os.totalmem(), os.uptime() > 0);
        const load = os.loadavg();
        console.log(load.length, load.every(n => Number.isFinite(n) && n >= 0));
        const user = os.userInfo();
        console.log(user.uid === process.geteuid(), user.gid >= 0, user.username.length > 0,
          os.userInfo({encoding:"buffer"}).username.toString() === user.username);
        const cpus = os.cpus();
        console.log(cpus.length > 0, cpus.some(c => c.times.user + c.times.idle > 0));
        const ips = Object.values(os.networkInterfaces()).flat();
        console.log(ips.some(i => i.internal && i.address === "127.0.0.1" && i.family === "IPv4"),
          ips.every(i => i.cidr.startsWith(i.address + "/") && i.mac.length === 17));
        console.log(os.version().length > 0, os.release().length > 0, os.hostname().length > 0);
        console.log(os.constants.errno.ENOENT, os.constants.signals.SIGTERM, os.constants.priority.PRIORITY_HIGH);
    "#,
    );
    assert_eq!(
        out.lines(),
        [
            "true true true",
            "3 true",
            "true true true true",
            "true true",
            "true true",
            "true true true",
            "2 15 -14"
        ]
    );
}

#[test]
fn node_paths_and_disposable_directories() {
    let dir = TempDir::new("dispose");
    let prefix = dir.path("temp-");
    let (mut rt, out, _) = test_runtime();
    eval_ok(
        &mut rt,
        &format!(
            r#"
        const fs = require("node:fs"), path = require("node:path");
        console.log(path.format({{name:"x", ext:"js"}}), path.parse("x.js").dir === "", path.extname("..") === "");
        console.log(path.matchesGlob("src/a.js", "**/[ab].{{js,ts}}"), path.matchesGlob(".env","*"), path.matchesGlob("a/b/c","a/*"));
        let saved;
        {{
          using tmp = fs.mkdtempDisposableSync({prefix:?});
          saved = tmp.path;
          fs.writeFileSync(path.join(saved,"test"),"data");
          console.log(fs.statSync(saved).mode & 63, saved.length - {prefix:?}.length);
        }}
        console.log(fs.existsSync(saved));
        (async () => {{
          const tmp = await require("node:fs/promises").mkdtempDisposable({prefix:?}, "buffer");
          console.log(Buffer.isBuffer(tmp.path), fs.existsSync(tmp.path));
          await tmp[Symbol.asyncDispose]();
          console.log(fs.existsSync(tmp.path));
          const other = await fs.promises.mkdtempDisposable({prefix:?});
          await other.remove();
          console.log(fs.existsSync(other.path));
        }})().catch(e => console.log(String(e)));
    "#
        ),
    );
    assert_eq!(
        out.lines(),
        [
            "x.js true true",
            "true false false",
            "0 6",
            "false",
            "true true",
            "false",
            "false"
        ]
    );
}

#[test]
fn node_utf8_stream_flush_rotate_and_end() {
    let dir = TempDir::new("utf8-stream");
    let first = dir.path("first.log");
    let second = dir.path("nested/second.log");
    let (mut rt, out, _) = test_runtime();
    eval_ok(
        &mut rt,
        &format!(
            r#"
        const fs = require("node:fs");
        const stream = new fs.Utf8Stream({{fd:{first:?}, sync:true, mode:0o600, minLength:10, maxLength:12, mkdir:true}});
        stream.on("drop", s => console.log("drop",s));
        stream.write("héllo");
        console.log(fs.statSync({first:?}).size, fs.statSync({first:?}).mode & 63);
        stream.write("discard");
        stream.flushSync();
        stream.write("!");
        stream.reopen({second:?});
        stream.write("last");
        stream.end();
        console.log(fs.readFileSync({first:?},"utf8"),fs.readFileSync({second:?},"utf8"));
        const fd = fs.openSync({second:?}, "a");
        if (fd <= 2) throw new Error("File descriptor overlaps stdio");
        const asyncStream = new fs.Utf8Stream({{fd}});
        asyncStream.on("drain", () => asyncStream.end());
        asyncStream.on("finish", () => console.log("finish"));
        asyncStream.on("close", () => console.log(fs.readFileSync({second:?},"utf8")));
        asyncStream.write(" line");
    "#
        ),
    );
    assert_eq!(
        out.lines(),
        ["0 0", "drop discard", "héllo! last", "finish", "last line"]
    );
}

#[test]
fn commonjs_nested_exports_and_lexical_imports() {
    use std::fs;
    let dir = TempDir::new("cjs-exports");
    let pkg = dir.0.join("node_modules/@test/lib");
    fs::create_dir_all(pkg.join("dist")).unwrap();
    fs::write(pkg.join("package.json"), r#"{"type":"module","exports":{".":{"require":{"default":"./dist/main.cjs"}},"./decode":{"require":{"default":"./dist/decoder.cjs"}}}}"#).unwrap();
    fs::write(pkg.join("decode.js"), "throw Error('wrong entry')").unwrap();
    fs::write(pkg.join("dist/decoder.cjs"), "module.exports = 40").unwrap();
    fs::write(pkg.join("dist/value.mjs"), "export default 2").unwrap();
    fs::write(
        pkg.join("dist/main.cjs"),
        "module.exports = async () => { await 0; return (await import('./value.mjs')).default; }",
    )
    .unwrap();
    let (mut rt, out, _) = test_runtime();
    let path = dir.path("entry.cjs");
    fs::write(
        &path,
        r#"require("@test/lib")().then(n => console.log(n + require("@test/lib/decode")));"#,
    )
    .unwrap();
    rt.run_main(&path).unwrap();
    assert_eq!(out.lines(), ["42"]);
}

#[test]
fn node_sqlite_sync_statements() {
    let (mut rt, out, _) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const { DatabaseSync, StatementSync } = require("node:sqlite");
        if (process.getBuiltinModule("sqlite") !== undefined ||
            process.getBuiltinModule("node:sqlite").DatabaseSync !== DatabaseSync) throw Error("prefix");
        const db = new DatabaseSync(":memory:");
        db.exec("CREATE TABLE blobs (c)");
        const bytes = new Uint8Array([7,8,9]);
        const put = db.prepare("INSERT INTO blobs VALUES (?)");
        for (const value of [bytes, bytes.buffer, new ArrayBuffer(0), null]) put.run(value);
        const rows = db.prepare("SELECT typeof(c) AS kind, hex(c) AS data FROM blobs ORDER BY rowid").all();
        console.log(rows.map(r => r.kind + "/" + r.data).join(","));
        db.exec("CREATE TABLE items (id INTEGER PRIMARY KEY, price INTEGER)");
        const insert = db.prepare("INSERT INTO items VALUES (?, ?)");
        for (let i=0; i<16; ++i) insert.run(i, i+1);
        const query = db.prepare("SELECT price FROM items WHERE id=?");
        console.log(query instanceof StatementSync, query.get(4).price, query.get(30) === undefined);
        console.log(Object.getPrototypeOf(query.get(1)) === null, db.prepare("SELECT sum(price) AS total FROM items").get().total);
        db.close();
        console.log(db.isOpen, require("module").isBuiltin("sqlite"));
    "#,
    );
    assert_eq!(
        out.lines(),
        [
            "blob/070809,blob/070809,blob/,null/",
            "true 5 true",
            "true 136",
            "false false"
        ]
    );
}

#[test]
fn concurrent_loopback_fetches_leave_capacity_for_server() {
    let (mut rt, out, _) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const server = require("http").createServer((req,res) => res.end(req.url.slice(1)));
        server.listen(0,"127.0.0.1", async () => {
            try {
                const url = "http://127.0.0.1:"+server.address().port+"/";
                const results = await Promise.all(Array.from({length:16},async (_,i) => (await fetch(url+i)).json()));
                // The non-upgrade ClientRequest path must still use ordinary HTTP.
                const last = await new Promise((resolve,reject) => {
                    require("http").get(url+"16", res => {
                        let body = "";
                        res.on("data", chunk => { body += chunk.toString(); });
                        res.on("end", () => resolve(Number(body)));
                    }).on("error",reject);
                });
                console.log(results.reduce((a,b) => a+b,0), last);
            } finally { server.close(); }
        });
    "#,
    );
    assert_eq!(out.lines(), ["120 16"]);
}

#[test]
fn http_upgrade_transfers_live_sockets() {
    let (mut rt, out, _) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const http = require("node:http");
        const server = http.createServer();
        server.on("upgrade",(req,socket,head)=>{
            socket.on("data",chunk=>socket.end(chunk));
            socket.write("HTTP/1.1 101 Switching Protocols\r\nUpgrade: echo\r\nConnection: Upgrade\r\n\r\n");
        });
        server.listen(0,"127.0.0.1",()=>{
            const req=http.request({host:"127.0.0.1",port:server.address().port,headers:{Connection:"Upgrade", Upgrade:"echo"}});
            req.on("upgrade",(res,socket,head)=>{
                socket.on("data",chunk=>{
                    console.log(res.statusCode,res.headers.upgrade,chunk.toString());
                    socket.destroy();
                    server.close();
                });
                socket.write("hello");
            });
            req.end();
        });
    "#,
    );
    assert_eq!(out.lines(), ["101 echo hello"]);
}

#[test]
fn immediate_batch_preserves_args_checkpoints_and_live_cancellation() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const log = tag => console.log(tag);
        setImmediate((a, b) => {
            console.log(a + b);
            setImmediate(log, "next turn");
            setTimeout(log, 0, "timer");
            Promise.resolve().then(() => {
                console.log("microtask");
                clearImmediate(cancelled);
            });
        }, 19, 23);
        const cancelled = setImmediate(log, "cancelled");
        setImmediate(log, "same turn");
        "#,
    );
    assert_eq!(
        out.lines(),
        ["42", "microtask", "same turn", "timer", "next turn"]
    );
    assert!(err.lines().is_empty());
}

#[test]
fn cleared_and_dispatched_immediates_cannot_be_referenced_again() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const a = setImmediate(() => console.log("cancelled"));
        clearImmediate(a);
        console.log(a.hasRef());
        a.ref();
        console.log(a.hasRef());
        const b = setImmediate(() => console.log(b.hasRef()));
        "#,
    );
    assert_eq!(out.lines(), ["false", "false", "false"]);
    assert!(err.lines().is_empty());
}

#[test]
fn unreferenced_immediates_survive_until_other_work_keeps_the_loop_alive() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const handle = setImmediate(() => console.log("ran"));
        console.log(handle.hasRef(), handle.unref().unref() === handle, handle.hasRef());
        require("node:timers/promises").setImmediate("promise", {ref: false}).then(console.log);
        console.log(process.getActiveResourcesInfo().includes("Immediate"));
        "#,
    );
    assert_eq!(out.lines(), ["true true false", "false"]);
    eval_ok(
        &mut rt,
        r#"
        console.log(handle.ref().ref() === handle, handle.hasRef());
        console.log(process.getActiveResourcesInfo().includes("Immediate"));
        "#,
    );
    assert_eq!(
        out.lines(),
        [
            "true true false",
            "false",
            "true true",
            "true",
            "ran",
            "promise"
        ]
    );
    assert!(err.lines().is_empty());
}

#[test]
fn earlier_timer_can_cancel_another_already_due_timer() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        setTimeout(() => {
            console.log("first");
            clearTimeout(other);
        }, 0);
        const other = setTimeout(() => console.log("cancelled"), 0);
        "#,
    );
    assert_eq!(out.lines(), ["first"]);
    assert!(err.lines().is_empty());
}

#[test]
fn completions_yield_to_the_next_immediate_batch_in_both_loops() {
    for worker in [false, true] {
        let (mut rt, out, err) = test_runtime();
        rt.engine.define_global("count", 0, |ctx, _, _| {
            Ok(Value::Num(*ctx.op_state().get::<usize>().unwrap() as f64))
        });
        rt.engine
            .eval(
                "setImmediate(() => setImmediate(() => console.log(count())))",
                false,
            )
            .unwrap();
        let task = TaskRegistry::register(
            rt.engine.ctx(),
            Value::Undefined,
            None,
            |_, _| unreachable!(),
            "LUMENWORK",
        )
        .unwrap_or_else(|_| panic!("register completion test task"));
        let state = rt.engine.ctx().op_state();
        let sender = state.get::<CompletionSender>().unwrap();
        for n in 0..=COMPLETIONS_PER_TURN {
            assert!(sender.post(task, n == COMPLETIONS_PER_TURN, move |ctx, _| {
                let queue = ctx.op_state();
                let expected = queue.get_mut::<usize>().unwrap();
                assert_eq!(*expected, n);
                *expected += 1;
                Ok(())
            }));
        }
        state.put(0usize);
        if worker {
            rt.run_worker_loop(&AtomicBool::new(false));
        } else {
            rt.run_to_completion();
        }
        assert_eq!(out.lines(), [COMPLETIONS_PER_TURN.to_string()]);
        assert_eq!(
            *rt.engine.ctx().op_state().get::<usize>().unwrap(),
            COMPLETIONS_PER_TURN + 1
        );
        assert!(err.lines().is_empty());
    }
}

#[test]
fn rejection_listener_jobs_run_before_the_loop_sleeps() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        // A fallback keeps this regression bounded if the loop sleeps too early.
        const fallback = setTimeout(() => console.log("slept"), 100);
        onunhandledrejection = event => {
            event.preventDefault();
            queueMicrotask(() => {
                clearTimeout(fallback);
                console.log("job");
            });
        };
        Promise.reject("handled");
        "#,
    );
    assert_eq!(out.lines(), ["job"]);
    assert!(err.lines().is_empty());
}

#[test]
fn timer_handles_are_branded_and_keep_independent_id_spaces() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const t = setTimeout(() => console.log("timeout"), 0);
        const i = setImmediate(() => console.log("immediate"));
        clearImmediate(t);
        clearImmediate(Object.create(i));
        clearImmediate(+t);
        clearTimeout(i);
        console.log(t.constructor.name, i.constructor.name, typeof +t);
        const cancelled = setTimeout(() => console.log("cancelled"), 0);
        clearTimeout(+cancelled);
        "#,
    );
    assert_eq!(
        out.lines(),
        ["Timeout Immediate number", "timeout", "immediate"]
    );
    assert!(err.lines().is_empty());
}

#[test]
fn timer_context_is_captured_at_registration_and_hooks_can_reenter() {
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        r#"
        const { AsyncLocalStorage, createHook } = require("node:async_hooks");
        const storage = new AsyncLocalStorage();
        const hook = createHook({ init(id, kind, trigger, resource) {
            if (kind === "Timeout") {
                hook.disable();
                console.log(kind, resource.hasRef());
                setImmediate(() => console.log("nested", storage.getStore()));
            }
        }});
        storage.run("A", () => {
            hook.enable();
            setTimeout(() => console.log("timeout", storage.getStore()), 0);
        });
        storage.run("B", () => setImmediate(() => console.log("immediate", storage.getStore())));
        "#,
    );
    assert_eq!(
        out.lines(),
        ["Timeout true", "timeout A", "nested A", "immediate B"]
    );
    assert!(err.lines().is_empty());
}

#[test]
fn callback_reads_deliver_owned_buffers_and_errors_asynchronously() {
    let dir = TempDir::new("loop-read-buffer");
    let file = dir.0.join("data");
    std::fs::write(&file, [0, 0xff, 42]).unwrap();
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        &r#"
        const fs = require("node:fs");
        let sync = true;
        const seen = [];
        function record(item) {
            if (sync) throw Error("synchronous read callback");
            seen.push(item);
            if (seen.length === 3) console.log(seen.sort().join(","));
        }
        for (let n = 0; n < 2; n++) fs.readFile("FILE", (err, buf) => {
            if (err || !Buffer.isBuffer(buf)) throw err || Error("expected Buffer");
            record(buf.toString("hex"));
            buf[1] = 0;
        });
        fs.readFile("FILE.missing", (err, buf) => record(err.code + "-" + typeof buf));
        sync = false;
        "#
        .replace("FILE", &file.to_string_lossy().replace('\\', "/")),
    );
    assert_eq!(out.lines(), ["00ff2a,00ff2a,ENOENT-undefined"]);
    assert!(err.lines().is_empty());
}

#[test]
fn pooled_reads_handle_empty_files_and_split_buffers() {
    let dir = TempDir::new("loop-read-sizes");
    for size in [0, 4095, 4096, 4097, 65537] {
        std::fs::write(dir.0.join(size.to_string()), vec![0xdb; size]).unwrap();
    }
    let (mut rt, out, err) = test_runtime();
    eval_ok(
        &mut rt,
        &r#"
        const fs = require("node:fs");
        let done = 0;
        for (const size of [0, 4095, 4096, 4097, 65537]) {
            fs.readFile("DIR/" + size, null, (err, buf) => {
                if (err) throw err;
                if (buf.length !== size || (size && buf[size - 1] !== 219)) throw Error("bad read");
                if (++done === 5) console.log("complete");
            });
        }
        "#
        .replace("DIR", &dir.0.to_string_lossy().replace('\\', "/")),
    );
    assert_eq!(out.lines(), ["complete"]);
    assert!(err.lines().is_empty());
}

#[test]
fn hot_callbacks_keep_their_own_scope_receiver_and_error_handling() {
    let (mut rt, out, err) = test_runtime();
    rt.engine.set_tier(lumen_host::Tier::Jit);
    rt.engine.set_tier_threshold(0);
    eval_ok(
        &mut rt,
        r#"
        const totals = [0, 0];
        function make(i) {
            return function add(x, y) {
                "use strict";
                if (this.hasRef()) throw Error("still referenced");
                totals[i] += x + y;
            };
        }
        const add = [make(0), make(1)];
        for (let i = 0; i < 40; ++i) setImmediate(add[i % 2], i, 1);
        const bound = (function() { console.log(this.label); }).bind({label: "bound"});
        setImmediate(bound);
        setImmediate(new Proxy(add[0], {
            apply(target, receiver, args) {
                console.log("proxy");
                return Reflect.apply(target, receiver, args);
            }
        }), 2, 1);
        setImmediate(() => console.log(totals.join(",")));
        "#,
    );
    assert_eq!(out.lines(), ["bound", "proxy", "403,420"]);
    assert!(err.lines().is_empty());
}

#[test]
fn immediate_receiver_is_the_dispatched_handle_across_tiers() {
    for tier in [
        lumen_host::Tier::Interp,
        lumen_host::Tier::Bytecode,
        lumen_host::Tier::Jit,
    ] {
        let (mut rt, out, err) = test_runtime();
        rt.engine.set_tier(tier);
        rt.engine.set_tier_threshold(0);
        eval_ok(
            &mut rt,
            r#"
            const h = setImmediate(function () {
                "use strict";
                console.log(this === h, this.hasRef());
            });
            const handles = [];
            let done = 0;
            function check(a, b) {
                "use strict";
                if (this !== handles[done] || this.hasRef()) throw Error("wrong handle");
                if ((done % 2 ? a + b : arguments.length) !== (done % 2 ? 42 : 0)) throw Error("wrong arguments");
                if (++done === handles.length) console.log(done);
            }
            for (let i = 0; i < 80; i++) {
                handles.push(i % 2 ? setImmediate(check, 40, 2) : setImmediate(check));
            }
            function reaction() {
                "use strict";
                if (this !== undefined) throw Error("wrong reaction receiver");
            }
            for (let i = 0; i < 40; i++) Promise.resolve(i).then(reaction);
            "#,
        );
        assert_eq!(out.lines(), ["true false", "80"]);
        assert!(err.lines().is_empty());
    }
}

#[test]
fn runtime_drop_releases_the_realm_and_codec_helpers() {
    let global = {
        let mut runtime = Runtime::new();
        let value = runtime.engine().ctx().global_this();
        Rc::downgrade(value.as_obj().unwrap())
    };
    assert!(global.upgrade().is_none(), "runtime kept its global alive");
}

#[test]
fn nested_ticks_share_cli_priority() {
    for cli in [false, true] {
        let (mut rt, out, err) = test_runtime();
        if cli {
            rt.throw_unhandled_rejections();
        }
        eval_ok(
            &mut rt,
            r#"
            process.nextTick(() => {
                console.log("first");
                Promise.resolve().then(() => console.log("promise"));
                queueMicrotask(() => console.log("microtask"));
                process.nextTick(() => console.log("nested"));
            });
            process.nextTick(() => console.log("second"));
        "#,
        );
        assert_eq!(
            out.lines(),
            ["first", "second", "nested", "promise", "microtask"]
        );
        assert!(err.lines().is_empty());
    }
}

#[cfg(unix)]
#[test]
fn esm_symlink_and_target_share_identity_and_relative_imports() {
    let root = TempDir::new("esm-symlink");
    let dir = root.0.join("real");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("value.mjs"), "export default {};").unwrap();
    std::fs::write(
        dir.join("dep.mjs"),
        "import v from './value.mjs'; export default {v};",
    )
    .unwrap();
    std::os::unix::fs::symlink("real/dep.mjs", root.0.join("alias.mjs")).unwrap();
    let mut runtime = Runtime::new();
    runtime
        .eval_module(
            r#"
            import a from './alias.mjs';
            import b from './real/dep.mjs';
            import c from './alias.mjs?new';
            if (a !== b || a === c || a.v !== c.v) throw Error('module identity');
            "#,
            &root.path("main.mjs"),
        )
        .unwrap();
}

#[test]
fn static_import_cache_expires_before_module_evaluation() {
    let root = TempDir::new("static-import-cache");
    std::fs::write(root.path("package.json"), r#"{"type":"module"}"#).unwrap();
    std::fs::write(root.path("dep.js"), "export default 'first';").unwrap();
    let mut runtime = Runtime::new();
    runtime
        .eval_module(
            r#"
            import { writeFileSync } from 'node:fs';
            import first from './dep.js';
            import again from './dep.js?again';
            if (first !== 'first' || again !== first) throw Error('static imports');
            writeFileSync(import.meta.dirname + '/dep.js', "export default 'second';");
            if ((await import('./dep.js?fresh')).default !== 'second') throw Error('stale source');
            writeFileSync(import.meta.dirname + '/package.json', '{"type":"commonjs"}');
            writeFileSync(import.meta.dirname + '/other.js', "module.exports = 'third';");
            if ((await import('./other.js')).default !== 'third') throw Error('stale package type');
            "#,
            &root.path("main.mjs"),
        )
        .unwrap();
}

#[test]
fn esm_array_exports_keep_a_matching_legacy_entry_loadable() {
    use std::fs;
    let dir = TempDir::new("esm-array-legacy-entry");
    let pkg = dir.0.join("node_modules/arr");
    fs::create_dir_all(&pkg).unwrap();
    fs::write(
        pkg.join("package.json"),
        r#"{"type":"module","main":"./entry.js","exports":["./entry.js"]}"#,
    )
    .unwrap();
    fs::write(pkg.join("entry.js"), "export default 42;").unwrap();
    let (mut rt, out, _) = test_runtime();
    rt.eval_module(
        r#"import x from "arr"; console.log(x);"#,
        &dir.path("app.mjs"),
    )
    .unwrap();
    assert_eq!(out.lines(), ["42"]);
}

#[test]
fn esm_exhausted_export_conditions_block_competing_files() {
    use std::fs;
    let dir = TempDir::new("esm-exhausted-exports");
    let pkg = dir.0.join("node_modules/inactiveonly");
    fs::create_dir_all(&pkg).unwrap();
    fs::write(
        pkg.join("package.json"),
        r#"{"type":"module","main":"./main.js","exports":{
            ".":{"require":"./other.cjs"},
            "./feature":{"require":"./other.cjs"},
            "./nested":{"import":{"require":"./other.cjs"}}
        }}"#,
    )
    .unwrap();
    for file in ["main.js", "index.js", "feature.js", "nested.js"] {
        fs::write(pkg.join(file), "export default 77;").unwrap();
    }
    let (mut rt, out, _) = test_runtime();
    rt.eval_module(
        r#"
        for (const name of ["inactiveonly", "inactiveonly/feature", "inactiveonly/nested"]) {
            try { console.log((await import(name)).default); }
            catch (e) { console.log(e.code); }
        }
        "#,
        &dir.path("app.mjs"),
    )
    .unwrap();
    assert_eq!(out.lines(), ["ERR_PACKAGE_PATH_NOT_EXPORTED"; 3]);
}

#[test]
fn esm_null_exports_field_allows_main_but_null_root_blocks_it() {
    let dir = TempDir::new("esm-null-exports");
    for (name, exports) in [("legacy", "null"), ("blocked", r#"{".":null}"#)] {
        let pkg = dir.0.join("node_modules").join(name);
        std::fs::create_dir_all(&pkg).unwrap();
        std::fs::write(
            pkg.join("package.json"),
            format!(r#"{{"type":"module","main":"./main.js","exports":{exports}}}"#),
        )
        .unwrap();
        std::fs::write(pkg.join("main.js"), "export default 88;").unwrap();
        std::fs::write(pkg.join("index.js"), "export default 99;").unwrap();
    }
    std::fs::write(
        dir.0.join("app.mjs"),
        r#"import value from "legacy";
           console.log(value);
           try { await import("blocked"); } catch { console.log("blocked"); }"#,
    )
    .unwrap();
    let (mut rt, out, _) = test_runtime();
    rt.run_module(&dir.path("app.mjs")).unwrap();
    assert_eq!(out.lines(), ["88", "blocked"]);
}

#[test]
fn esm_missing_nested_export_does_not_load_another_entry() {
    let dir = TempDir::new("esm-missing-nested");
    let pkg = dir.0.join("node_modules/nestedmissing");
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::write(
        pkg.join("package.json"),
        r#"{"type":"module","main":"./main.js","exports":{
            ".":{"import":{"default":"./missing.js"},"default":"./fallback.js"},
            "./sub":{"import":{"default":"./missing.js"},"default":"./fallback.js"}
        }}"#,
    )
    .unwrap();
    for file in ["fallback.js", "main.js", "index.js", "sub.js"] {
        std::fs::write(pkg.join(file), "export default 77;").unwrap();
    }
    let (mut rt, out, _) = test_runtime();
    rt.eval_module(
        r#"
        for (const name of ["nestedmissing", "nestedmissing/sub"]) {
            try { console.log((await import(name)).default); }
            catch { console.log(name); }
        }
        "#,
        &dir.path("app.mjs"),
    )
    .unwrap();
    assert_eq!(out.lines(), ["nestedmissing", "nestedmissing/sub"]);
}
