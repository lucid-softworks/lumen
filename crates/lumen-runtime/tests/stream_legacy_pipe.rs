use lumen_host::Tier;
use lumen_runtime::{Completion, Runtime};

fn run_in_all_tiers(source: &str) {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut runtime = Runtime::with_tier(Some(tier));
        match runtime.eval(source).expect("source parses") {
            Completion::Value(_) => {}
            Completion::Throw { name, message } => {
                panic!("uncaught {name} in {tier:?}: {message}");
            }
        }
    }
}

#[test]
fn legacy_stream_pipe_forwards_data_end_and_pipe_event() {
    run_in_all_tiers(
        r#"
        const assert = require("node:assert/strict");
        const { Stream, Readable } = require("node:stream");
        const { EventEmitter } = require("node:events");

        assert.strictEqual(typeof Stream.prototype.pipe, "function");
        assert.notStrictEqual(Stream.prototype.pipe, Readable.prototype.pipe);

        const src = new Stream();
        const dest = new EventEmitter();
        const log = [];
        src.readable = true;
        dest.writable = true;
        dest.on("pipe", (s) => log.push(["pipe", s === src]));
        dest.write = (x) => { log.push(["write", x]); return true; };
        dest.end = () => log.push(["end"]);

        assert.strictEqual(src.pipe(dest), dest);
        src.emit("data", "hello");
        src.emit("end");
        src.emit("data", "after-end");
        src.emit("end");

        assert.deepStrictEqual(log, [["pipe", true], ["write", "hello"], ["end"]]);
        assert.strictEqual(src.listenerCount("data"), 0);
        assert.strictEqual(src.listenerCount("end"), 0);
        assert.strictEqual(src.listenerCount("close"), 0);
        assert.strictEqual(dest.listenerCount("drain"), 0);
        assert.strictEqual(dest.listenerCount("error"), 0);
        "#,
    );
}

#[test]
fn legacy_stream_pipe_handles_backpressure_end_false_close_stdio_and_writable() {
    run_in_all_tiers(
        r#"
        const assert = require("node:assert/strict");
        const { Stream } = require("node:stream");
        const { EventEmitter } = require("node:events");

        // Pause on write() === false; resume on drain only while readable.
        {
          const src = new Stream();
          const dest = new EventEmitter();
          const log = [];
          src.readable = true;
          src.pause = () => log.push("pause");
          src.resume = () => log.push("resume");
          dest.writable = true;
          dest.write = (x) => { log.push("write:" + x); return false; };
          dest.end = () => log.push("end");
          src.pipe(dest);
          src.emit("data", "a");
          dest.emit("drain");
          src.readable = false;
          dest.emit("drain");
          src.emit("end");
          assert.deepStrictEqual(log, ["write:a", "pause", "resume", "end"]);
        }

        // end: false leaves dest open while still cleaning up on end.
        {
          const src = new Stream();
          const dest = new EventEmitter();
          const log = [];
          src.readable = true;
          dest.writable = true;
          dest.write = (x) => { log.push("write:" + x); return true; };
          dest.end = () => log.push("end");
          dest.destroy = () => log.push("destroy");
          src.pipe(dest, { end: false });
          src.emit("data", "a");
          src.emit("end");
          src.emit("data", "b");
          assert.deepStrictEqual(log, ["write:a"]);
          assert.strictEqual(src.listenerCount("data"), 0);
        }

        // close before end calls dest.destroy once and prevents a later end().
        {
          const src = new Stream();
          const dest = new EventEmitter();
          const log = [];
          src.readable = true;
          dest.writable = true;
          dest.write = (x) => { log.push("write:" + x); return true; };
          dest.end = () => log.push("end");
          dest.destroy = () => log.push("destroy");
          src.pipe(dest);
          src.emit("close");
          src.emit("end");
          assert.deepStrictEqual(log, ["destroy"]);
        }

        // _isStdio skips auto end/destroy.
        {
          const src = new Stream();
          const dest = new EventEmitter();
          const log = [];
          src.readable = true;
          dest.writable = true;
          dest._isStdio = true;
          dest.write = (x) => { log.push("write:" + x); return true; };
          dest.end = () => log.push("end");
          dest.destroy = () => log.push("destroy");
          src.pipe(dest);
          src.emit("end");
          src.emit("close");
          assert.deepStrictEqual(log, []);
        }

        // dest.writable === false skips writes.
        {
          const src = new Stream();
          const dest = new EventEmitter();
          const log = [];
          dest.writable = false;
          dest.write = (x) => { log.push("write:" + x); return true; };
          dest.end = () => log.push("end");
          src.pipe(dest);
          src.emit("data", "skip");
          assert.deepStrictEqual(log, []);
        }
        "#,
    );
}

#[test]
fn legacy_stream_pipe_cleans_up_on_error_and_rethrows_when_unhandled() {
    run_in_all_tiers(
        r#"
        const assert = require("node:assert/strict");
        const { Stream, Readable } = require("node:stream");
        const { EventEmitter } = require("node:events");

        for (const side of ["source", "destination"]) {
          const src = new Stream();
          const dest = new Stream();
          const endpoint = side === "source" ? src : dest;
          let observed;
          endpoint.once("error", () => { observed = src.listenerCount("data"); });
          src.pipe(dest);
          assert.strictEqual(endpoint.emit("error", new Error("handled")), true);
          assert.strictEqual(observed, 0);
        }

        // A duplex destination can still accept writes after its readable side ends.
        for (const event of ["end", "close"]) {
          const src = new Stream();
          const dest = new Stream();
          const log = [];
          dest.writable = true;
          dest.write = chunk => log.push(chunk);
          dest.end = () => log.push("ended");
          src.pipe(dest);
          dest.emit(event);
          src.emit("data", "hello");
          src.emit("end");
          assert.deepStrictEqual(log, event === "end" ? ["hello", "ended"] : []);
        }

        // Error with another listener cleans up without throwing.
        {
          const src = new Stream();
          const dest = new EventEmitter();
          const errs = [];
          dest.writable = true;
          dest.write = () => true;
          dest.end = () => {};
          src.on("error", (e) => errs.push("src:" + e.message));
          src.pipe(dest);
          src.emit("error", new Error("boom1"));
          assert.deepStrictEqual(errs, ["src:boom1"]);
          assert.strictEqual(src.listenerCount("data"), 0);
          assert.strictEqual(dest.listenerCount("drain"), 0);
        }

        // Error with no other listener cleans up and rethrows.
        {
          const src = new Stream();
          const dest = new EventEmitter();
          dest.writable = true;
          dest.write = () => true;
          dest.end = () => {};
          src.pipe(dest);
          assert.throws(() => src.emit("error", new Error("boom2")), /boom2/);
          assert.strictEqual(src.listenerCount("data"), 0);
          assert.strictEqual(dest.listenerCount("error"), 0);
        }

        // Dest error with no other listener also cleans up and rethrows.
        {
          const src = new Stream();
          const dest = new EventEmitter();
          dest.writable = true;
          dest.write = () => true;
          dest.end = () => {};
          src.pipe(dest);
          assert.throws(() => dest.emit("error", new Error("dest-boom")), /dest-boom/);
          assert.strictEqual(src.listenerCount("data"), 0);
          assert.strictEqual(src.listenerCount("error"), 0);
        }

        // Modern Readable.prototype.pipe remains intact.
        {
          const readable = new Readable();
          const dest = new EventEmitter();
          const chunks = [];
          let ended = false;
          dest.write = (c) => { chunks.push(c.toString()); return true; };
          dest.end = () => { ended = true; };
          readable.pipe(dest);
          readable.push(Buffer.from("ok"));
          readable.push(null);
          queueMicrotask(() => {
            assert.deepStrictEqual(chunks, ["ok"]);
            assert.strictEqual(ended, true);
          });
        }
        "#,
    );
}

#[test]
fn legacy_pipe_accepts_destinations_without_prepend_listener() {
    run_in_all_tiers(
        r#"
        const assert = require("node:assert/strict");
        const { Stream } = require("node:stream");
        const src = new Stream();
        const events = new Stream();
        const log = [];
        const dest = {
            writable: true,
            on: events.on.bind(events),
            emit: events.emit.bind(events),
            removeListener: events.removeListener.bind(events),
            write: chunk => log.push(chunk),
            end: () => log.push("ended"),
        };
        src.pipe(dest);
        src.emit("data", "hello");
        src.emit("end");
        assert.deepStrictEqual(log, ["hello", "ended"]);
        assert.strictEqual(src.listenerCount("data"), 0);
        assert.strictEqual(events.listenerCount("error"), 0);

        // Without prependListener, Node iterates the manually created pair
        // live. Removing the pipe handler leaves the original for next time.
        events.prependListener = undefined;
        events.once("error", e => log.push(e.message));
        src.pipe(events);
        events.emit("error", new Error("first"));
        assert.deepStrictEqual(log, ["hello", "ended"]);
        assert.strictEqual(events.listenerCount("error"), 1);
        assert.strictEqual(src.listenerCount("data"), 0);
        assert.strictEqual(events.listenerCount("drain"), 0);
        events.emit("error", new Error("second"));
        assert.deepStrictEqual(log, ["hello", "ended", "second"]);
        assert.strictEqual(events.listenerCount("error"), 0);
        "#,
    );
}

#[test]
fn legacy_pipe_respects_private_error_listeners() {
    run_in_all_tiers(
        r#"
        const assert = require("node:assert/strict");
        const { Stream } = require("node:stream");
        const src = new Stream();
        const events = new Stream();
        const dest = {
            on(type, fn) { events.on(type, fn); },
            removeListener(type, fn) { events.removeListener(type, fn); },
            emit(type, ...args) {
                for (const fn of events.listeners(type)) fn.apply(this, args);
            },
            writable: true,
            write() { return true; },
            end() {},
        };
        const error = new Error("oops");
        let calls = 0;
        src.pipe(dest);
        dest.on("error", e => {
            assert.strictEqual(e, error);
            calls++;
        });
        dest.emit("error", error);
        assert.strictEqual(calls, 1);
        assert.strictEqual(src.listenerCount("data"), 0);
        assert.strictEqual(events.listenerCount("drain"), 0);
        assert.strictEqual(events.listenerCount("error"), 1);

        // An explicit zero delegates the unhandled error to the emitter.
        events.removeAllListeners("error");
        dest.listenerCount = type => events.listenerCount(type);
        const emit = dest.emit;
        const errors = [];
        dest.emit = function(type, ...args) {
            if (type === "error") errors.push(args[0]);
            return emit.call(this, type, ...args);
        };
        src.pipe(dest);
        dest.emit("error", error);
        assert.deepStrictEqual(errors, [error, error]);
        assert.strictEqual(events.listenerCount("error"), 0);
        "#,
    );
}
