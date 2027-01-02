use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;

use lumen_host::Tier;
use lumen_runtime::{Completion, ConsoleOut, Runtime};

#[derive(Clone, Default)]
struct Captured(Rc<RefCell<Vec<u8>>>);
impl Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn streams_account_for_exact_reads_backpressure_and_corking() {
    let mut runtime = Runtime::new();
    let out = Captured::default();
    runtime.engine().ctx().op_state().put(ConsoleOut {
        out: Box::new(out.clone()),
        err: Box::new(Captured::default()),
    });
    let source = r#"
      const { Readable, Writable, Duplex } = require("node:stream");
      const readable = new Readable({ highWaterMark: 5 });
      console.log("push", readable.push(Buffer.from("abc")), readable.push(Buffer.from("def")), readable.readableLength, readable.readableHighWaterMark);
      console.log("read", readable.read(4).toString(), readable.readableLength, readable.read(2).toString(), readable.readableLength);

      const first = { id: 1 }, objects = new Readable({ objectMode: true, highWaterMark: 2 });
      console.log("objects", objects.push(first), objects.push({ id: 2 }), objects.readableLength, objects.read() === first, objects.readableObjectMode);

      const writes = [];
      const writable = new Writable({ highWaterMark: 3, write(chunk, encoding, callback) { writes.push(chunk.toString()); queueMicrotask(callback); } });
      writable.on("drain", () => console.log("drain", writable.writableLength));
      writable.on("finish", () => console.log("finish", writes.join("")));
      console.log("pressure", writable.write("ab"), writable.write("cd"), writable.writableLength, writable.writableHighWaterMark);
      writable.end();

      const batches = [];
      const batched = new Writable({
        write(_chunk, _encoding, callback) { callback(); },
        writev(chunks, callback) { batches.push(chunks.map(value => value.chunk.toString()).join("+")); callback(); }
      });
      batched.cork(); batched.write("one"); batched.write("two"); batched.end();
      batched.on("finish", () => console.log("batch", batches.length, batches[0]));

      const duplex = new Duplex({ objectMode: true, read() {}, write(_chunk, _encoding, callback) { callback(); } });
      console.log("duplex", duplex.readableObjectMode, duplex.writableObjectMode);

      const oneShot = new Readable();
      oneShot.once("data", chunk => console.log("once", chunk.toString()));
      oneShot.on("end", () => console.log("once-end"));
      oneShot.push(Buffer.from("fast"));
      oneShot.push(null);
    "#;
    match runtime.eval(source).expect("source parses") {
        Completion::Value(_) => {}
        Completion::Throw { name, message } => panic!("uncaught {name}: {message}"),
    }
    assert_eq!(
        String::from_utf8(out.0.borrow().clone())
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "push true false 6 5",
            "read abcd 2 ef 0",
            "objects true false 2 true true",
            "pressure true false 4 3",
            "duplex true true",
            "once fast",
            "once-end",
            "drain 2",
            "batch 1 one+two",
            "finish abcd",
        ]
    );
}

#[test]
fn writable_normalizes_chunks_before_queuing_writes() {
    let mut runtime = Runtime::new();
    let source = r#"
        const { Writable, Duplex } = require("node:stream");
        const assert = require("node:assert/strict");
        globalThis.events = [];
        function record(chunk, encoding) {
            events.push([Buffer.isBuffer(chunk) ? chunk.toString("hex") : chunk, encoding]);
        }
        function write(chunk, encoding, done) {
            record(chunk, encoding);
            done();
        }

        const w = new Writable({ highWaterMark: 2, write });
        w.cork();
        assert.throws(() => w.write(Buffer.from("a"), "bogus"), { code: "ERR_UNKNOWN_ENCODING" });
        assert.equal(w.write("é"), false);
        assert.equal(w.writableLength, 2);
        w.uncork();
        new Writable({ write }).setDefaultEncoding("hex").end("ff");
        new Writable({ decodeStrings: false, write }).end("text");
        new Writable({ decodeStrings: false, write }).write("a", "buffer");
        new Duplex({ writableObjectMode: true, write }).end("object", "hex");

        const batch = new Writable({
            defaultEncoding: "latin1",
            writev(entries, done) {
                for (const { chunk, encoding } of entries) record(chunk, encoding);
                done();
            }
        });
        batch.cork();
        batch.write("é");
        batch.write("4142", "hex");
        batch.write("€", "utf-16le");
        batch.write(Buffer.from("C"));
        batch.end(new Uint8Array([0, 68, 69]).subarray(1));
    "#;
    if let Completion::Throw { name, message } = runtime.eval(source).unwrap() {
        panic!("{name}: {message}");
    }
    let verify = r#"
        assert.deepEqual(events, [
            ["c3a9", "buffer"], ["ff", "buffer"], ["text", "utf8"], ["a", "buffer"], ["object", "hex"],
            ["e9", "buffer"], ["4142", "buffer"], ["ac20", "buffer"], ["43", "buffer"], ["4445", "buffer"]
        ]);
    "#;
    if let Completion::Throw { name, message } = runtime.eval(verify).unwrap() {
        panic!("{name}: {message}");
    }
}

#[test]
fn writable_runs_idle_hooks_before_return_but_defers_callbacks() {
    let source = r#"
        const assert = require("node:assert/strict");
        const { Writable, Duplex } = require("node:stream");
        globalThis.events = [];
        for (const Writer of [Writable, Duplex]) {
            const log = [];
            events.push(log);
            const w = new Writer({
                highWaterMark: 1,
                write(chunk, encoding, done) {
                    log.push("hook:" + chunk);
                    done();
                }
            });
            w.on("drain", () => log.push("drain"));
            for (const chunk of ["a", "b"]) {
                const accepted = w.write(chunk, () => log.push("callback:" + chunk));
                log.push("after:" + chunk);
                assert.equal(accepted, true);
                assert.equal(w.writableLength, 0);
            }
            assert.deepEqual(log, ["hook:a", "after:a", "hook:b", "after:b"]);
        }

        // Releasing a held write starts the buffered hook before notifying
        // the first caller. The second callback is still deferred.
        globalThis.queued = [];
        let release;
        const held = new Writable({
            objectMode: true,
            write(n, encoding, done) {
                queued.push("hook:" + n);
                if (n === 1) release = done;
                else done();
            }
        });
        held.write(1, () => queued.push("first"));
        held.write(2, () => queued.push("second"));
        assert.deepEqual(queued, ["hook:1"]);
        release();
        assert.deepEqual(queued, ["hook:1", "hook:2", "first"]);

        // A reentrant write goes behind the entire uncorked buffer.
        const order = [];
        const corked = new Writable({
            objectMode: true,
            write(n, encoding, done) {
                order.push(n);
                if (n === 1) this.write(3);
                done();
            }
        });
        corked.cork();
        corked.write(1);
        corked.write(2);
        assert.deepEqual(order, []);
        corked.uncork();
        assert.deepEqual(order, [1, 2, 3]);
    "#;
    let verify = r#"
        assert.deepEqual(queued, ["hook:1", "hook:2", "first", "second"]);
        for (const log of events) {
            assert.deepEqual(log, [
                "hook:a", "after:a", "hook:b", "after:b", "callback:a", "callback:b"
            ]);
        }
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut runtime = Runtime::with_tier(Some(tier));
        runtime.engine().set_tier_threshold(0);
        for code in [source, verify] {
            if let Completion::Throw { name, message } = runtime.eval(code).unwrap() {
                panic!("{tier:?}: {name}: {message}");
            }
        }
    }
}

#[test]
fn writable_bound_destroy_preserves_idle_hook_timing() {
    let source = r#"
        const assert = require("node:assert/strict");
        const { Writable, Duplex } = require("node:stream");
        globalThis.logs = [];
        class CustomWritable extends Writable {
            destroy(error) { return super.destroy(error); }
        }
        for (const Writer of [Writable, Duplex, CustomWritable]) {
            for (const wrap of ["none", "bound", "forwarding"]) {
                const log = [];
                logs.push(log);
                const w = new Writer({
                    highWaterMark: 1,
                    write(chunk, encoding, done) {
                        log.push("hook:" + chunk);
                        done();
                    }
                });
                if (wrap === "bound") w.destroy = w.destroy.bind(w);
                if (wrap === "forwarding") {
                    const original = w.destroy;
                    w.destroy = function(error) { return original.call(this, error); };
                }
                assert.equal(w.write("x", () => log.push("callback:x")), true);
                log.push("after:x");
                assert.equal(w.writableLength, 0);
                assert.deepEqual(log, ["hook:x", "after:x"]);
            }
        }
    "#;
    let verify = r#"
        for (const log of logs) {
            assert.deepEqual(log, ["hook:x", "after:x", "callback:x"]);
        }
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut runtime = Runtime::with_tier(Some(tier));
        runtime.engine().set_tier_threshold(0);
        for code in [source, verify] {
            if let Completion::Throw { name, message } = runtime.eval(code).unwrap() {
                panic!("{tier:?}: {name}: {message}");
            }
        }
    }
}

#[test]
fn writable_inline_destroy_returns_false_and_settles_callback_once() {
    let source = r#"
        const assert = require("node:assert/strict");
        const { Writable, Duplex } = require("node:stream");
        globalThis.destroyCases = [];
        for (const Writer of [Writable, Duplex]) {
            for (const highWaterMark of [0, 1, 16]) {
                const events = [];
                const w = new Writer({
                    highWaterMark,
                    read() {},
                    write(chunk, encoding, done) {
                        events.push("hook");
                        this.destroy();
                        done();
                    },
                });
                destroyCases.push({events, w});
                w.on("close", () => events.push("close"));
                w.on("drain", () => events.push("drain"));
                w.on("error", err => events.push(err.code));
                const accepted = w.write("x", err => {
                    assert.equal(err == null, true);
                    events.push("callback");
                });
                events.push(`after:${accepted}:${w.destroyed}`);
                assert.deepEqual(events, ["hook", "after:false:true"]);
            }
        }
    "#;
    let verify = r#"
        for (const {events, w} of destroyCases) {
            assert.deepEqual(events, ["hook", "after:false:true", "close", "callback"]);
            assert.equal(w.writableLength, 0);
        }
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut runtime = Runtime::with_tier(Some(tier));
        runtime.engine().set_tier_threshold(0);
        for code in [source, verify] {
            if let Completion::Throw { name, message } = runtime.eval(code).unwrap() {
                panic!("{tier:?}: {name}: {message}");
            }
        }
    }
}

#[test]
fn zero_watermark_drains_for_checkpoint_deferred_sync_write() {
    // CJS entry: the first write captures a pre-job tick origin and
    // the promise-queued second write a post-job one, so its dispatch
    // is deferred; completing it synchronously must still drain.
    let source = r#"
        const assert = require("node:assert/strict");
        const { Duplex } = require("node:stream");
        globalThis.drainCases = [];
        for (const highWaterMark of [0, 16]) {
            const events = [];
            let releaseFirst;
            const s = new Duplex({
                readable: false,
                highWaterMark,
                read() {},
                write(chunk, _encoding, cb) {
                    events.push("hook");
                    if (chunk.toString().startsWith("1")) releaseFirst = cb;
                    else cb();
                },
            });
            s.on("drain", () => events.push("drain"));
            const first = s.write("1".repeat(16));
            Promise.resolve().then(() => { s.write("2".repeat(16)); });
            setImmediate(() => releaseFirst());
            drainCases.push({events, s, first});
        }
    "#;
    let verify = r#"
        for (const {events, s} of drainCases) {
            assert.ok(events.includes("drain"));
            assert.equal(s.writableLength, 0);
            assert.equal(s._writableState.needDrain, false);
        }
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut runtime = Runtime::with_tier(Some(tier));
        runtime.engine().set_tier_threshold(0);
        for code in [source, verify] {
            if let Completion::Throw { name, message } = runtime.eval(code).unwrap() {
                panic!("{tier:?}: {name}: {message}");
            }
        }
    }
}

#[test]
fn transport_synchronous_write_failure_propagates_through_deferred_callback() {
    let source = r#"
        const assert = require("node:assert/strict");
        const net = require("node:net");
        const boom = new Error("boom");
        globalThis.transportCases = [];
        {
            const events = [];
            class FailingSocket extends net.Socket {
                _write(_chunk, _encoding, done) { done(boom); }
            }
            const socket = new FailingSocket();
            socket.on("error", err => events.push(err === boom ? "error:boom" : "error:other"));
            socket.on("close", () => events.push("close"));
            socket.write("x", err => events.push(err === boom ? "write-cb:boom" : "write-cb:other"));
            transportCases.push({events, socket, boom});
        }
        {
            const events = [];
            const socket = new net.Socket();
            socket.on("error", () => events.push("error"));
            socket.on("close", () => events.push("close"));
            socket.write("x", () => events.push("write-cb"));
            transportCases.push({events, socket, boom: null});
        }
    "#;
    let verify = r#"
        const [failing, unconnected] = transportCases;
        assert.equal(failing.socket.errored, failing.boom);
        assert.equal(failing.socket.destroyed, true);
        assert.deepEqual(
            failing.events.filter(name => name.startsWith("error") || name === "close"),
            ["error:boom", "close"],
        );
        assert.ok(failing.events.includes("write-cb:boom"));
        assert.notEqual(unconnected.socket.errored, null);
        assert.equal(unconnected.socket.destroyed, true);
        assert.ok(unconnected.events.includes("error"));
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut runtime = Runtime::with_tier(Some(tier));
        runtime.engine().set_tier_threshold(0);
        for code in [source, verify] {
            if let Completion::Throw { name, message } = runtime.eval(code).unwrap() {
                panic!("{tier:?}: {name}: {message}");
            }
        }
    }
}

#[test]
fn writable_accounts_for_synchronous_callback_errors() {
    let source = r#"
        const assert = require("node:assert/strict");
        const { Writable } = require("node:stream");
        globalThis.cases = [];
        for (const autoDestroy of [true, false]) {
            for (const highWaterMark of [0, 1, 10]) {
                const events = [], failure = Error("write-failed");
                const w = new Writable({
                    autoDestroy, highWaterMark,
                    write(chunk, encoding, done) {
                        events.push("hook");
                        done(failure);
                    }
                });
                cases.push({events, autoDestroy, w});
                w.on("error", err => { assert.equal(err, failure); events.push("error"); });
                w.on("drain", () => events.push("drain"));
                w.on("close", () => events.push("close"));
                const accepted = w.write("x", err => {
                    assert.equal(err, failure);
                    events.push("callback");
                });
                events.push(`after:${accepted}:${w.writableLength}`);
                assert.equal(w.errored, failure);
                assert.equal(w.writable, false);
                assert.equal(w.destroyed, false);
                assert.deepEqual(events, ["hook", "after:false:0"]);
            }
        }
    "#;
    let verify = r#"
        for (const {events, autoDestroy, w} of cases) {
            const expected = ["hook", "after:false:0", "callback", "error"];
            if (autoDestroy) expected.push("close");
            assert.deepEqual(events, expected);
            assert.equal(w.writableLength, 0);
            assert.equal(w.destroyed, autoDestroy);
        }
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut runtime = Runtime::with_tier(Some(tier));
        runtime.engine().set_tier_threshold(0);
        for code in [source, verify] {
            if let Completion::Throw { name, message } = runtime.eval(code).unwrap() {
                panic!("{tier:?}: {name}: {message}");
            }
        }
    }
}

#[test]
fn writable_synchronous_failure_settles_buffered_callbacks_without_more_hooks() {
    let source = r#"
        const assert = require("node:assert/strict");
        const { Writable } = require("node:stream");
        globalThis.cases = [];
        for (const autoDestroy of [true, false]) {
            for (const batched of [true, false]) {
                const events = [], failure = Error("write-failed");
                const w = new Writable({
                    autoDestroy, highWaterMark: 1,
                    write(chunk, encoding, done) {
                        events.push("hook:" + chunk);
                        done(failure);
                    },
                    writev(entries, done) {
                        events.push("batch:" + entries.map(x => x.chunk).join(","));
                        done(failure);
                    }
                });
                cases.push({events, autoDestroy, batched, w});
                w.on("error", err => { assert.equal(err, failure); events.push("error"); });
                w.on("drain", () => events.push("drain"));
                w.on("close", () => events.push("close"));
                w.on("finish", () => events.push("finish"));
                const callback = name => err => {
                    assert.equal(err, failure);
                    events.push(name);
                };
                if (batched) w.cork();
                assert.equal(w.write("a", callback("a")), false);
                if (!batched) assert.equal(w.writableLength, 0);
                assert.equal(w.write("b", callback("b")), false);
                if (batched) w.uncork();
                assert.equal(w.writableLength, batched ? 0 : 1);
                w.end(callback("end"));
                assert.equal(w.errored, failure);
                assert.deepEqual(events, [batched ? "batch:a,b" : "hook:a"]);
            }
        }
    "#;
    let verify = r#"
        for (const {events, autoDestroy, batched, w} of cases) {
            const expected = [batched ? "batch:a,b" : "hook:a", "a", "b"];
            expected.push(...(autoDestroy ? ["end", "error", "close"] : ["error", "end"]));
            assert.deepEqual(events, expected);
            assert.equal(w.writableLength, 0);
            assert.equal(w.writableFinished, false);
        }
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut runtime = Runtime::with_tier(Some(tier));
        runtime.engine().set_tier_threshold(0);
        for code in [source, verify] {
            if let Completion::Throw { name, message } = runtime.eval(code).unwrap() {
                panic!("{tier:?}: {name}: {message}");
            }
        }
    }
}

#[test]
fn writable_synchronous_error_callbacks_drain_reentrant_writes() {
    let source = r#"
        const assert = require("node:assert/strict");
        const { Writable } = require("node:stream");
        globalThis.cases = [];
        for (const autoDestroy of [false, true]) {
            for (const corked of [false, true]) {
                const events = [], failure = Error("write-failed");
                const w = new Writable({
                    autoDestroy, highWaterMark: 1,
                    write(chunk, encoding, done) {
                        events.push("hook:" + chunk);
                        done(failure);
                    }
                });
                cases.push({events, autoDestroy, corked, w});
                w.on("error", err => { assert.equal(err, failure); events.push("error"); });
                w.on("close", () => events.push("close"));
                w.on("drain", () => events.push("drain"));
                w.write("a", err => {
                    assert.equal(err, failure);
                    events.push("callback:a:" + w.writableLength);
                    if (corked) w.cork();
                    const accepted = w.write("b", err => {
                        assert.equal(err, failure);
                        events.push("callback:b:" + w.writableLength);
                        const accepted = w.write("c", err => {
                            assert.equal(err, failure);
                            events.push("callback:c:" + w.writableLength);
                        });
                        events.push(`after:c:${accepted}:${w.writableLength}`);
                    });
                    events.push(`after:b:${accepted}:${w.writableLength}`);
                });
                assert.deepEqual(events, ["hook:a"]);
            }
        }
    "#;
    let verify = r#"
        for (const {events, autoDestroy, w} of cases) {
            const expected = [
                "hook:a", "callback:a:0", "after:b:false:1",
                "callback:b:0", "after:c:false:1", "callback:c:0", "error"
            ];
            if (autoDestroy) expected.push("close");
            assert.deepEqual(events, expected);
            assert.equal(w.writableLength, 0);
        }
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut runtime = Runtime::with_tier(Some(tier));
        runtime.engine().set_tier_threshold(0);
        for code in [source, verify] {
            if let Completion::Throw { name, message } = runtime.eval(code).unwrap() {
                panic!("{tier:?}: {name}: {message}");
            }
        }
    }
}

#[test]
fn writable_serializes_reentrant_writes_and_waits_for_final() {
    let mut runtime = Runtime::new();
    let source = r#"
        const { Writable } = require("node:stream");
        globalThis.events = [];
        let active = false;
        const w = new Writable({
            objectMode: true,
            write(chunk, encoding, done) {
                if (active) events.push("overlap");
                active = true;
                const complete = () => {
                    // The first hook starts inside write(0). Reenter while it is
                    // still active, after the outer loop has submitted 1..199.
                    if (chunk === 0) {
                        w.write(200);
                        w.end();
                    }
                    events.push(chunk);
                    active = false;
                    done();
                    done(); // A stale completion must not advance a later write.
                };
                if (chunk % 2) complete();
                else setImmediate(complete);
            },
            final(done) { setImmediate(() => { events.push("final"); done(); }); }
        });
        w.on("finish", () => events.push("finish"));
        for (let i = 0; i < 200; ++i) w.write(i);
        if (!active || events.length) throw Error("expected first write in flight");
    "#;
    if let Completion::Throw { name, message } = runtime.eval(source).unwrap() {
        panic!("{name}: {message}");
    }
    let verify = r#"
        if (events.length !== 203 || events[201] !== "final" || events[202] !== "finish")
            throw Error(events.join());
        for (let i = 0; i <= 200; ++i) if (events[i] !== i) throw Error("order " + i);
    "#;
    if let Completion::Throw { name, message } = runtime.eval(verify).unwrap() {
        panic!("{name}: {message}");
    }
}

#[test]
fn writable_destroy_from_completion_callback_does_not_emit_drain() {
    let mut runtime = Runtime::new();
    let source = r#"
        const { Writable } = require("node:stream");
        globalThis.events = [];
        const w = new Writable({
            highWaterMark: 1,
            write(chunk, encoding, done) { done(); }
        });
        w.on("drain", () => events.push("drain"));
        w.on("close", () => events.push("close"));
        w.write("x", () => {
            events.push("callback");
            w.destroy();
        });
    "#;
    if let Completion::Throw { name, message } = runtime.eval(source).unwrap() {
        panic!("{name}: {message}");
    }
    match runtime.eval("events.join(',')").unwrap() {
        Completion::Value(result) => assert_eq!(result, "callback,close"),
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}

#[test]
fn writable_reports_errors_and_drains_corked_batches_in_order() {
    let mut runtime = Runtime::new();
    let source = r#"
        const { Writable } = require("node:stream");
        globalThis.events = [];
        const failed = new Writable({
            write(chunk, encoding, done) { done(Error(chunk)); }
        });
        failed.on("error", err => events.push("error " + err.message));
        failed.write("first", err => events.push("callback " + err.message));
        const w = new Writable({
            write(chunk, encoding, done) { done(); },
            writev(entries, done) {
                events.push(entries.map(item => item.chunk).join("+"));
                setImmediate(done);
            }
        });
        w.cork();
        w.write("a", () => events.push("a"));
        w.write("b", () => events.push("b"));
        w.end(() => events.push("end"));
        w.on("finish", () => events.push("finish"));
    "#;
    if let Completion::Throw { name, message } = runtime.eval(source).unwrap() {
        panic!("{name}: {message}");
    }
    match runtime.eval("events.join(',')").unwrap() {
        Completion::Value(result) => {
            assert_eq!(result, "a+b,callback first,error first,a,b,end,finish")
        }
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}

#[test]
fn promise_pipeline_drains_terminal_async_generators() {
    let mut runtime = Runtime::new();
    let source = r#"
        const { Readable, promises, addAbortSignal } = require("node:stream");
        const { pipeline } = require("node:stream/promises");
        globalThis.events = [];
        (async () => {
            let bytes = 0, yielded = 0;
            const input = Readable.from(Array.from({ length: 100 }, () => "x".repeat(1024)));
            await pipeline(input, async function* (source) {
                for await (const chunk of source) {
                    bytes += chunk.length;
                    yield chunk;
                    yielded++;
                }
                yield "tail";
                events.push("drained");
            });
            events.push(bytes, yielded);

            const failure = Error("generator failed");
            try {
                await promises.pipeline(Readable.from(["x"]), async function* (source) {
                    for await (const chunk of source) yield chunk;
                    throw failure;
                });
            } catch (err) {
                if (err === failure) events.push("rejected");
            }

            const controller = new AbortController();
            const stream = addAbortSignal(controller.signal, new Readable());
            const pending = pipeline(stream, async function* (source) {
                for await (const chunk of source) yield chunk;
            });
            controller.abort();
            try { await pending; } catch (err) {
                if (err === controller.signal.reason) events.push("aborted");
            }
        })();
    "#;
    if let Completion::Throw { name, message } = runtime.eval(source).unwrap() {
        panic!("{name}: {message}");
    }
    match runtime.eval("events.join(',')").unwrap() {
        Completion::Value(result) => assert_eq!(result, "drained,102400,100,rejected,aborted"),
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}

#[test]
fn callback_pipeline_keeps_generator_output_for_the_caller() {
    let mut runtime = Runtime::new();
    let source = r#"
        const { Readable, pipeline } = require("node:stream");
        globalThis.events = [];
        const output = pipeline(Readable.from(["a", "b"]), async function* (source) {
            for await (const chunk of source) yield chunk.toUpperCase();
        }, err => events.push(err ? "error" : "done"));
        setImmediate(() => output.on("data", chunk => events.push(chunk)));
    "#;
    if let Completion::Throw { name, message } = runtime.eval(source).unwrap() {
        panic!("{name}: {message}");
    }
    match runtime.eval("events.join(',')").unwrap() {
        Completion::Value(result) => assert_eq!(result, "A,B,done"),
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}
