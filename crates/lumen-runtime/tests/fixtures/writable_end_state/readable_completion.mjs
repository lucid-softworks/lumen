import assert from "node:assert/strict";
import { AsyncResource, createHook } from "node:async_hooks";
import { once } from "node:events";
import { Duplex, PassThrough, Readable, Transform, Writable, finished, pipeline } from "node:stream";
import { finished as finishedPromise, pipeline as pipelinePromise } from "node:stream/promises";

const turn = () => new Promise(resolve => setImmediate(resolve));
// A read observes EOF from synchronous finalization even when the runtime
// defers dispatch. It cannot consume a later write, flush or buffered data.
for (const mode of [
  "empty", "object", "filter", "duplex", "afterCallback", "before", "buffer", "asyncFlush", "asyncWrite",
]) {
  for (const size of mode === "buffer" ? [0] : [0, 1, undefined]) {
    let s;
    if (mode === "duplex") {
      s = new Duplex({ read() {}, final(cb) { this.push(null); cb(); } });
    } else if (mode === "afterCallback") {
      s = new Duplex({ read() {}, final(cb) { cb(); this.push(null); } });
    } else if (mode === "asyncFlush") {
      s = new Transform({ flush(cb) { setImmediate(cb); } });
    } else if (mode === "filter" || mode === "asyncWrite") {
      s = new Transform({
        transform(chunk, encoding, cb) {
          if (mode === "asyncWrite") setImmediate(cb);
          else cb();
        },
      });
    } else {
      s = new PassThrough({ objectMode: mode === "object" });
    }
    const events = [];
    for (const name of ["finish", "end", "close"]) s.on(name, () => events.push(name));
    finished(s, error => events.push(error ?? "callback"));
    finishedPromise(s).then(() => events.push("promise"));
    if (mode === "before") s.read(size);
    if (["filter", "asyncWrite", "buffer"].includes(mode)) s.end("abc");
    else s.end();
    if (mode !== "before") s.read(size);
    await turn();
    await turn();
    if (["before", "buffer", "asyncFlush", "asyncWrite"].includes(mode)) {
      assert.deepEqual(events, ["finish"], mode);
      if (mode === "buffer") assert.equal(s.read().toString(), "abc");
      else s.read(0);
      await turn();
    }
    assert.deepEqual(events, ["finish", "end", "close", "callback", "promise"], mode);
  }
}

// Draining exactly the buffered chunk still requires another read.
for (const objectMode of [false, true]) {
  const s = new PassThrough({ objectMode });
  s.end("x");
  s.read(0);
  queueMicrotask(() => {
    assert.equal(s.read(0), null);
    assert.equal(s.readableLength, 1);
    s.read(1);
  });
  await turn();
  assert.equal(s.readableLength, 0);
  assert.equal(s.closed, false);
  s.read(0);
  await turn();
  assert.equal(s.closed, true);
}

// Checking whether to submit _final must not add a getter or has trap.
for (const present of [false, true]) {
  let gets = 0;
  const s = new Proxy(new Duplex({ read() {} }), {
    get(target, key, receiver) {
      if (key !== "_final") return Reflect.get(target, key, receiver);
      gets++;
      return present ? cb => cb() : undefined;
    },
    has(target, key) {
      assert.notEqual(key, "_final");
      return Reflect.has(target, key);
    },
  });
  s.end();
  await turn();
  assert.equal(s.writableFinished, true);
  assert.equal(gets, present ? 2 : 1);
  s.destroy();
}

// A synchronous Duplex finalizer may produce data and EOF together.
// The chained binding must be initialized before the listener runs.
for (const data of [false, true]) {
  const events = [];
  const s = new Duplex({
    read() {},
    final(cb) {
      if (data) this.push("last");
      this.push(null);
      cb();
    },
  }).on("readable", () => {
    const chunk = s.read();
    events.push(chunk === null ? "eof" : String(chunk));
  }).end();
  events.push("returned");
  finished(s, error => events.push(error ?? "callback"));
  finishedPromise(s).then(() => events.push("promise"));
  await turn();
  assert.deepEqual(events, ["returned", data ? "last" : "eof", "callback", "promise"]);
  assert.equal(s.closed, true);
}

// read(0) may queue end before the notification runs. The listener
// still observes EOF and must be removed before close.
for (const Stream of [Duplex, Transform]) {
  const events = [];
  const s = new Stream({ read() {}, final(cb) { this.push(null); cb(); } });
  s.once("readable", () => events.push("readable"));
  s.on("end", () => events.push("end"));
  s.on("close", () => events.push("close"));
  s.end();
  s.read(0);
  await turn();
  assert.deepEqual(events, ["readable", "end", "close"]);
  assert.equal(s.listenerCount("readable"), 0);
}

// The finalizer's job submits its tick before the later listener's read.
for (const Stream of [Duplex, Transform, PassThrough]) {
  const s = new Stream({
    read() {},
    final(cb) {
      queueMicrotask(() => process.nextTick(() => { this.push(null); cb(); }));
    },
  });
  const events = [];
  finished(s, error => events.push(error ?? "callback"));
  finishedPromise(s).then(() => events.push("promise"));
  s.end();
  queueMicrotask(() => s.on("readable", () => {}));
  await turn();
  assert.deepEqual(events, ["callback", "promise"]);
  assert.equal(s.closed, true);
}

// A readable listener installed after end() still gets its EOF
// wake-up: the exact-sized read leaves the buffered EOF to a second
// notification instead of stranding whole-stream completion.
for (const install of ["sync", "microtask", "turn"]) {
  for (const laterEOF of [false, true]) {
    const s = new Duplex({
      read() {},
      final(cb) {
        this.push("x");
        if (laterEOF) setImmediate(() => this.push(null));
        else this.push(null);
        cb();
      },
    });
    const events = [];
    const reads = [];
    s.on("end", () => events.push("end"));
    s.on("finish", () => events.push("finish"));
    s.on("close", () => events.push("close"));
    finished(s, error => events.push(error ? "callback-error" : "callback"));
    finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
    s.end();
    const listen = () => s.on("readable", () => reads.push(s.read(1)?.toString() ?? null));
    if (install === "sync") listen();
    else if (install === "microtask") queueMicrotask(listen);
    else await turn().then(listen);
    await turn();
    await turn();
    await turn();
    await turn();
    assert.equal(reads[0], "x", install + ":" + laterEOF);
    // Node v26 strands this exact-sized late read; Lumen completes it
    // like the parent implementation.
    if (!process.versions.lumen) continue;
    assert.ok(events.includes("end"), install + ":" + laterEOF);
    assert.ok(events.includes("close"), install + ":" + laterEOF);
    assert.ok(events.includes("callback"), install + ":" + laterEOF);
    assert.ok(events.includes("promise"), install + ":" + laterEOF);
    assert.equal(s.closed, true, install + ":" + laterEOF);
    assert.equal(s.readableLength, 0, install + ":" + laterEOF);
  }
}

// An empty byte chunk pushed by end() does not buffer: it neither
// wakes readers nor strands EOF behind it. In object mode the same
// empty chunk is a real item that blocks completion until read.
for (const objectMode of [false, true]) {
  const s = new PassThrough({ objectMode });
  const results = [];
  s.on("readable", () => {});
  finished(s, error => results.push(["cb", error ?? null]));
  finishedPromise(s).then(() => results.push(["promise", null]), error => results.push(["promise", error]));
  s.end(Buffer.alloc(0));
  await turn();
  await turn();
  if (objectMode) {
    assert.deepEqual(results, [], String(objectMode));
    assert.equal(s.closed, false, String(objectMode));
    assert.equal(s.readableLength, 1, String(objectMode));
    const item = s.read();
    assert.equal(item?.length, 0, String(objectMode));
    await turn();
    await turn();
  }
  assert.equal(s.closed, true, String(objectMode));
  assert.equal(s.readableLength, 0, String(objectMode));
  const byName = Object.fromEntries(results);
  assert.equal(byName.cb, null, String(objectMode));
  assert.equal(byName.promise, null, String(objectMode));
}
{ // Flowing byte streams never emit empty data events.
  const s = new PassThrough();
  const seen = [];
  s.on("data", chunk => seen.push(chunk.toString()));
  s.write("");
  s.write("x");
  s.end();
  await turn();
  await turn();
  await turn();
  assert.deepEqual(seen, ["x"]);
  assert.equal(s.closed, true);
}

// A prepended readable listener installed after an inline EOF is
// woken for the buffered EOF just like on/once subscriptions are.
// Node v26 strands this too; Lumen completes it like the parent.
for (const prepend of ["prependOnceListener", "prependListener"]) {
  const s = new Duplex({
    read() {},
    final(cb) { this.push(null); cb(); },
  });
  const events = [];
  s.on("end", () => events.push("end"));
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  s.end();
  s[prepend]("readable", () => s.read());
  await turn();
  await turn();
  await turn();
  await turn();
  if (process.versions.lumen) {
    assert.ok(events.includes("end"), prepend);
    assert.ok(events.includes("close"), prepend);
    assert.ok(events.includes("callback"), prepend);
    assert.ok(events.includes("promise"), prepend);
    assert.equal(s.closed, true, prepend);
  }
}

// EOF supplied outside the synchronous finalizer is later than the read.
for (const mode of ["finish", "endCallback", "later"]) {
  const s = new Duplex({
    read() {},
    final(cb) {
      cb();
      if (mode === "later") queueMicrotask(() => this.push(null));
    },
  });
  if (mode === "finish") s.on("finish", () => s.push(null));
  s.end(() => { if (mode === "endCallback") s.push(null); });
  s.read(0);
  await turn();
  assert.equal(s.closed, false);
  s.read(0);
  await turn();
  assert.equal(s.closed, true);
}

// A late subscriber cannot turn cancellation into a successful EOF.
for (const buffered of [false, true]) {
  for (const timing of ["before", "after", "close", "later"]) {
    for (const failure of [undefined, new Error("cancel")]) {
      const s = new PassThrough();
      const events = [];
      for (const name of ["finish", "end", "close", "error"])
        s.on(name, () => events.push(name));
      const listen = () => s.on("readable", () => events.push("readable"));
      if (buffered) s.end("abc");
      else s.end();
      await turn();
      if (timing === "before") listen();
      if (timing === "close") s.once("close", listen);
      s.destroy(failure);
      if (timing === "after") { listen(); s.read(0); }
      await turn();
      if (timing === "later") { listen(); s.read(0); }
      await turn();
      assert.deepEqual(events, failure ? ["finish", "error", "close"] : ["finish", "close"]);
    }
  }
}

// A canceled finalizer can still report EOF. Record it for late finished()
// observers without waking readers during destruction or after close.
for (const timing of ["queued", "destroying", "closed"]) {
  const events = [];
  let release, close;
  const s = new Duplex({
    read() {},
    final(cb) {
      release = () => { assert.equal(this.push(null), false); cb(); };
      if (timing === "queued") release();
    },
    destroy(error, cb) { close = cb; },
  });
  for (const name of ["readable", "end", "finish", "close"])
    s.on(name, () => events.push(name));
  const watch = () => {
    finished(s, error => events.push(error?.code ?? "callback"));
    finishedPromise(s).then(() => events.push("promise"), error => events.push(error.code));
  };
  watch();
  s.end();
  if (timing !== "queued") await turn();
  s.destroy();
  if (timing === "destroying") release();
  close();
  await turn();
  if (timing === "closed") release();
  watch();
  await turn();
  const premature = "ERR_STREAM_PREMATURE_CLOSE";
  const first = timing === "closed" ? [premature, premature] : ["callback", "promise"];
  assert.deepEqual(events, [
    ...(timing === "queued" ? ["finish"] : []), "close", ...first, "callback", "promise",
  ]);
  assert.equal(s.closed, true);
  assert.equal(s.writableFinished, timing === "queued");
}

// A clean destroy preserves an already consumed EOF. Failure cancels it.
for (const failure of [undefined, new Error("cancel")]) {
  const s = new PassThrough();
  const events = [];
  for (const name of ["finish", "end", "error", "close"])
    s.on(name, () => events.push(name));
  s.end();
  await turn();
  s.read(0);
  s.destroy(failure);
  await turn();
  assert.deepEqual(events, failure ? ["finish", "error", "close"] : ["finish", "end", "close"]);
}

// A suspended module does not make a timer callback a promise job.
// Before and after await the module itself still runs in a checkpoint.
function checkCheckpoint(inModule) {
  const s = new Transform({ flush(cb) { process.nextTick(() => process.nextTick(cb)); } });
  const events = [];
  finished(s, error => events.push(error ?? "done"));
  finishedPromise(s).then(() => events.push("promise"));
  s.end();
  queueMicrotask(() => s.on("readable", () => {}));
  setImmediate(() => {
    assert.equal(s.closed, !inModule);
    assert.deepEqual(events, inModule ? [] : ["done", "promise"]);
    if (inModule) s.read();
  });
}
checkCheckpoint(true);
await new Promise(resolve => setTimeout(() => {
  checkCheckpoint(false);
  resolve();
}, 1));
checkCheckpoint(true);
await turn();

// A synchronously completed write whose dispatch was deferred by a
// checkpoint mismatch still notifies its caller after the hook returns:
// a destroy in that callback cannot discard the chunk pushed after cb().
// (In a CommonJS entry this is the first write submitted outside a
// checkpoint and the second from a promise continuation; the timer
// submission below produces the same mismatch in this ESM fixture.)
{
  const events = [];
  const failure = new Error("failure");
  const s = new Duplex({
    read() {},
    write(chunk, _encoding, cb) {
      if (chunk.toString() === "a") {
        this.push("a");
        cb();
      } else {
        cb();
        events.push("hook-after-cb:b");
        this.push("b");
      }
    },
  });
  s.on("data", chunk => events.push("data:" + chunk));
  s.on("error", () => {});
  await new Promise(resolve => setTimeout(() => {
    s.write("a");
    Promise.resolve().then(() => {
      s.write("b", () => { events.push("write-cb:b"); s.destroy(failure); });
      resolve();
    });
  }, 1));
  await turn();
  await turn();
  assert.deepEqual(events.filter(e => e.startsWith("data:")).sort(), ["data:a", "data:b"]);
  assert.ok(events.indexOf("hook-after-cb:b") < events.indexOf("write-cb:b"));
}

// The same deferred dispatch with a synchronous failure: the write and
// end callbacks (and the error event) notify after the hook returns.
{
  const events = [];
  const failure = new Error("failure");
  const s = new Duplex({
    read() {},
    write(chunk, _encoding, cb) {
      if (chunk.toString() === "a") {
        this.push("a");
        setImmediate(cb);
      } else {
        cb(failure);
        events.push("hook-after-cb:b");
      }
    },
  });
  s.on("data", chunk => events.push("data:" + chunk));
  s.on("error", err => events.push("error:" + err.message));
  await new Promise(resolve => setTimeout(() => {
    s.write("a");
    Promise.resolve().then(() => {
      s.write("b", err => events.push("write-cb:b:" + err.message));
      s.end(err => events.push("end-cb:" + err.message));
      resolve();
    });
  }, 1));
  await turn();
  await turn();
  await turn();
  const hookAfter = events.indexOf("hook-after-cb:b");
  assert.ok(hookAfter >= 0);
  assert.ok(hookAfter < events.indexOf("write-cb:b:failure"));
  assert.ok(hookAfter < events.indexOf("end-cb:failure"));
  assert.ok(events.indexOf("end-cb:failure") < events.indexOf("error:failure"));
}

function record(stream) {
  const events = [];
  for (const name of ["finish", "end", "close"]) stream.on(name, () => events.push(name));
  finished(stream, error => events.push(error ?? "done"));
  return events;
}

// Subscribing schedules one initial read. It can see an empty EOF reached
// in the same turn, but cannot consume one that arrives a turn later.
for (const method of ["on", "once"]) {
  for (const timing of ["promise", "sync", "later"]) {
    const s = new PassThrough();
    const events = record(s);
    s[method]("readable", () => events.push("readable"));
    finishedPromise(s).then(() => events.push("promise"));
    if (timing === "promise") await Promise.resolve();
    if (timing === "later") await turn();
    s.end();
    await turn();
    if (timing === "later") {
      assert.deepEqual(events, ["readable", "finish"]);
      assert.equal(s.destroyed, false);
      assert.equal(s.read(), null);
      await turn();
    }
    assert.deepEqual(events, ["readable", "finish", "end", "close", "done", "promise"]);
    assert.equal(s.closed, true);
  }
}

// A filtered write can reach EOF without ever producing a readable chunk.
// Same-turn completions precede the initial read. A held write does not.
for (const mode of ["sync", "multiple", "microtask", "held"]) {
  let release;
  const s = new Transform({
    transform(chunk, encoding, cb) {
      if (mode === "held") release = cb;
      else if (mode === "microtask") queueMicrotask(cb);
      else cb();
    },
  });
  const events = record(s);
  s.on("readable", () => events.push("readable"));
  finishedPromise(s).then(() => events.push("promise"));
  if (mode === "multiple") s.write("first");
  s.end("last");
  await turn();
  if (mode === "held") {
    assert.deepEqual(events, []);
    release();
    await turn();
    assert.deepEqual(events, ["readable", "finish"]);
    assert.equal(s.read(), null);
    await turn();
  }
  assert.deepEqual(events, ["readable", "finish", "end", "close", "done", "promise"]);
  assert.equal(s.closed, true);
}

// An earlier write or finalizer can queue a tick before the initial read.
// The read must not follow a second async step or a later submission.
for (const stage of ["write", "flush"]) {
  for (const delay of [0, 1, 2]) {
    for (const earlier of [true, false]) {
      for (const nested of [false, true]) {
        const complete = cb => {
          if (nested) process.nextTick(() => process.nextTick(cb));
          else process.nextTick(cb);
        };
        const s = new Transform({
          transform(chunk, encoding, cb) { complete(cb); },
          flush(cb) { if (stage === "flush") complete(cb); else cb(); },
        });
        const end = () => stage === "write" ? s.end("x") : s.end();
        const events = [];
        finished(s, error => events.push(error ?? "done"));
        finishedPromise(s).then(() => events.push("promise"));
        if (earlier) end();
        for (let i = 0; i < delay; i++) await Promise.resolve();
        s.on("readable", () => {});
        if (!earlier) end();
        await turn();
        assert.equal(s.closed, earlier && !nested);
        if (!s.closed) {
          assert.deepEqual(events, []);
          s.read();
          await turn();
        }
        assert.deepEqual(events, ["done", "promise"]);
      }
    }
  }
}

// A write and flush on separate ticks straddle the initial read even
// when subscription is delayed until the write has been dispatched.
for (const delay of [0, 1, 2]) {
  const s = new Transform({
    transform(chunk, encoding, cb) { process.nextTick(cb); },
    flush(cb) { process.nextTick(cb); },
  });
  s.end("x");
  for (let i = 0; i < delay; i++) await Promise.resolve();
  s.on("readable", () => {});
  await turn();
  assert.equal(s.closed, false);
  s.read();
  await turn();
  assert.equal(s.closed, true);
}

// A single-sided observer settles before the other side finishes. It must
// still observe a later cleanup failure until explicitly detached.
for (const ignored of ["readable", "writable"]) {
  await checkWatcher(ignored, PassThrough);
  await checkWatcher(ignored, Duplex);
}
async function checkWatcher(ignored, Stream) {
  const failure = new Error("cleanup failed");
  const events = [];
  function destroy(error, cb) { events.push("destroy"); cb(failure); }
  const s = Stream === Duplex ? new Duplex({ read() {}, destroy }) : new PassThrough({ destroy });
  s.resume();
  s.on("close", () => events.push("close"));
  const cleanup = finished(s, { [ignored]: false }, error => events.push(error ?? "done"));
  if (Stream === PassThrough) s.end();
  else {
    if (ignored === "readable") s.end();
    else s.push(null);
    await turn();
    assert.deepEqual(events, ["done"]);
    assert.equal(s.destroyed, false);
    if (ignored === "readable") s.push(null);
    else s.end();
  }
  await turn();
  assert.deepEqual(events, ["done", "destroy", "close"]);
  assert.equal(s.errored, failure);
  assert.equal(s.listenerCount("error"), 1);
  cleanup();
  assert.equal(s.listenerCount("error"), 0);
}

// Observing the EOF notification does not consume it.
{
  const s = new Duplex({ read() {} });
  const events = record(s);
  s.on("readable", () => events.push("readable"));
  s.end();
  await turn();
  s.push(null);
  await turn();
  assert.deepEqual(events, ["finish", "readable"]);
  assert.equal(s.destroyed, false);
  assert.equal(s.closed, false);
  assert.equal(s.read(), null);
  await turn();
  assert.deepEqual(events, ["finish", "readable", "end", "close", "done"]);
  assert.equal(s.destroyed, true);
  assert.equal(s.closed, true);
}

for (const method of ["on", "once"]) {
  const s = new PassThrough();
  const events = record(s);
  s.end("abc");
  await turn();
  s[method]("readable", () => events.push("readable", s.read().toString()));
  assert.deepEqual(events, ["finish"]);
  await turn();
  assert.deepEqual(events, ["finish", "readable", "abc", "end", "close", "done"]);
  assert.equal(s.closed, true);
}

// A queued synchronous hook can still produce output after calling back.
// The finalizer must not push EOF until the hook has returned.
for (const mode of ["write", "writev", "transform", "cancel"]) {
  const events = [];
  const tail = function (cb) {
    cb();
    if (mode === "cancel") this.destroy();
    else this.push("last");
  };
  const write = function (chunk, encoding, cb) {
    if (chunk.toString() === "first") setImmediate(cb);
    else tail.call(this, cb);
  };
  const s = mode === "transform"
    ? new Transform({ transform: write })
    : new Duplex({
        read() {},
        write,
        writev(entries, cb) { tail.call(this, cb); },
        final(cb) { this.push(null); cb(); },
      });
  s.on("data", chunk => events.push(chunk.toString()));
  s.on("end", () => events.push("end"));
  s.on("finish", () => events.push("finish"));
  let callback, promise;
  finished(s, error => { callback = error?.code ?? "ok"; });
  finishedPromise(s).then(() => { promise = "ok"; }, error => { promise = error.code; });
  s.write("first");
  if (mode === "writev") s.cork();
  s.write("second");
  if (mode === "writev") s.write("third");
  s.end();
  await turn();
  await turn();
  if (mode === "cancel") {
    assert.deepEqual(events, []);
    assert.equal(callback, "ERR_STREAM_PREMATURE_CLOSE");
  } else {
    assert.deepEqual(events.filter(e => e !== "finish"), ["last", "end"]);
    assert.equal(callback, "ok");
  }
  assert.equal(promise, callback);
  assert.equal(s.readableLength, 0);
  assert.equal(s.closed, true);
}

// Writing inside readable must wake the reader again without recursion.
for (const mode of ["on", "once", "partial", "object"]) {
  const s = new PassThrough({ objectMode: mode === "object" });
  const seen = [];
  let callback = false, promise = false;
  finished(s, error => { callback = !error; });
  finishedPromise(s).then(() => { promise = true; });
  let writing = false;
  function listen() {
    assert.equal(writing, false);
    const chunk = s.read(mode === "partial" && !seen.length ? 1 : undefined);
    if (chunk === null) return;
    seen.push(chunk.toString());
    if (seen.length === 1) {
      if (mode === "once") s.once("readable", listen);
      writing = true;
      s.write("b");
      writing = false;
    } else {
      if (mode === "partial") {
        const rest = s.read();
        if (rest !== null) seen.push(rest.toString());
      }
      s.end();
      if (mode === "once") s.read();
    }
  }
  s[mode === "once" ? "once" : "on"]("readable", listen);
  s.write(mode === "partial" ? "aa" : "a");
  await turn();
  await turn();
  assert.equal(seen.join(""), mode === "partial" ? "aab" : "ab");
  assert.equal(s.readableLength, 0);
  assert.deepEqual([callback, promise], [true, true]);
}

// A thrown hook still releases the write that already called back.
for (const queued of [false, true]) {
  const calls = [];
  const failure = new Error("after callback");
  const s = new Duplex({
    read() {},
    write(chunk, encoding, cb) {
      if (chunk.toString() === "a") {
        if (queued) this.write("b");
        cb();
        throw failure;
      }
      calls.push(chunk.toString());
      cb();
    },
    final(cb) { this.push(null); cb(); },
  });
  s.resume();
  assert.throws(() => s.write("a"), error => error === failure);
  s.end(queued ? undefined : "b", () => calls.push("end"));
  await turn();
  await turn();
  assert.deepEqual(calls, ["b", "end"]);
  assert.equal(s.writableLength, 0);
}

// A partial read followed by a new subscription is not a new push.
{
  const s = new PassThrough();
  s.end("ab");
  await turn();
  let calls = 0;
  s.once("readable", () => {
    calls++;
    assert.equal(s.read(1).toString(), "a");
    s.once("readable", () => calls++);
  });
  await turn();
  assert.equal(calls, 1);
  assert.equal(s.read().toString(), "b");
}

// Re-arming a one-shot listener does not announce the same bytes twice.
{
  const s = new PassThrough();
  s.end("abc");
  await turn();
  let calls = 0;
  s.once("readable", () => {
    calls++;
    s.once("readable", () => calls++);
  });
  await turn();
  assert.equal(calls, 1);
  assert.equal(s.closed, false);
  assert.equal(s.read().toString(), "abc");
  await turn();
  assert.equal(s.closed, true);
}

// Pipeline owns the last write, while the caller owns any readable output.
// A bounded turn also catches a missing callback or a pending promise.
for (const api of ["callback", "promise"]) {
  for (const input of [[], ["abc"]]) {
    const s = new PassThrough();
    const events = record(s);
    const source = Readable.from(input);
    const complete = error => events.push(error ?? "pipeline");
    if (api === "callback") pipeline(source, s, complete);
    else pipelinePromise(source, s).then(complete, complete);
    await turn();
    assert.deepEqual(events, ["finish", "pipeline"]);
    assert.equal(s.destroyed, false);
    assert.equal(s.read()?.toString(), input[0]);
    await turn();
    assert.deepEqual(events, ["finish", "pipeline", "end", "close", "done"]);
  }
}
// An intermediate writer can end its readable side before its finalizer
// settles. The caller still owns any output at the finished destination.
for (const api of ["callback", "promise"]) {
  for (const failure of [undefined, new Error("upstream final")]) {
    let release;
    const middle = new Duplex({
      read() {},
      write(chunk, enc, cb) { this.push(chunk); cb(); },
      final(cb) { this.push(null); release = cb; },
    });
    const output = new PassThrough();
    const results = [];
    const done = error => results.push(error ?? "done");
    const input = Readable.from(["x"]);
    if (api === "callback") pipeline(input, middle, output, done);
    else pipelinePromise(input, middle, output).then(done, done);
    await turn();
    assert.equal(output.writableFinished, true);
    assert.deepEqual(results, []);
    release(failure);
    await turn();
    assert.deepEqual(results, [failure ?? "done"]);
    assert.equal(output.destroyed, false);
    assert.equal(output.read().toString(), "x");
    await turn();
    assert.equal(results.length, 1);
  }
}

// A generator can intentionally stop consuming the preceding writer.
{
  const middle = new Duplex({
    read() {},
    write(chunk, enc, cb) { this.push(chunk); cb(); },
    final(cb) { this.push(null); cb(); },
  });
  const results = [];
  const output = new PassThrough();
  pipelinePromise(Readable.from(["x", "y", "z"]), middle, async function* (source) {
    for await (const chunk of source) { yield chunk; return; }
  }, output).then(() => results.push("done"), error => results.push(error));
  await turn();
  assert.deepEqual(results, ["done"]);
  output.resume();
}

// A writable-disabled source consumed by a generator that stops early is
// destroyed without EOF by design; that intentional cancellation is not a
// premature close, but a real _destroy error after full consumption is.
for (const api of ["callback", "promise"]) {
  for (const mode of ["break", "return", "all-cleanup-error"]) {
    const failure = new Error("cleanup");
    const source = new Duplex({ writable: false, objectMode: true, read() {} });
    if (mode === "all-cleanup-error")
      source._destroy = (error, cb) => setImmediate(() => cb(failure));
    const output = new PassThrough({ objectMode: true });
    const got = [];
    output.on("data", chunk => got.push(chunk));
    output.resume();
    const results = [];
    const complete = error => results.push(error ?? "done");
    const gen = mode === "return"
      ? async function* () { return; }
      : async function* (input) {
          for await (const chunk of input) { yield chunk; if (mode === "break") break; }
        };
    if (api === "callback") pipeline(source, gen, output, complete);
    else pipelinePromise(source, gen, output).then(complete, complete);
    queueMicrotask(() => {
      source.push("x");
      source.push("y");
      if (mode === "all-cleanup-error") source.push(null);
    });
    await turn();
    await turn();
    if (mode === "all-cleanup-error") {
      assert.deepEqual(results, [failure]);
      assert.deepEqual(got, ["x", "y"]);
    } else {
      assert.deepEqual(results, ["done"]);
      assert.deepEqual(got, mode === "break" ? ["x"] : []);
    }
  }
}

// Buffered EOF that a returning generator never reads is still released:
// an idle input will not emit end or close without a read.
for (const api of ["callback", "promise"]) {
  const source = new Duplex({ writable: false, read() {} });
  source.push(null);
  const output = new PassThrough();
  const got = [];
  output.on("data", chunk => got.push(chunk));
  output.resume();
  const results = [];
  const complete = error => results.push(error ?? "done");
  const gen = async function* () { return; };
  if (api === "callback") pipeline(source, gen, output, complete);
  else pipelinePromise(source, gen, output).then(complete, complete);
  await turn();
  await turn();
  assert.deepEqual(results, ["done"]);
  assert.deepEqual(got, []);
}
{
  const source = new Duplex({ writable: false, read() {} });
  source.push(null);
  const results = [];
  pipelinePromise(source, async function* () { return; })
    .then(() => results.push("done"), error => results.push(error));
  await turn();
  await turn();
  assert.deepEqual(results, ["done"]);
}
// Same release with buffered data ahead of the unconsumed EOF.
for (const api of ["callback", "promise"]) {
  const source = new Duplex({ writable: false, objectMode: true, read() {} });
  const output = new PassThrough({ objectMode: true });
  const got = [];
  output.on("data", chunk => got.push(chunk));
  output.resume();
  const results = [];
  const complete = error => results.push(error ?? "done");
  const gen = async function* () { return; };
  if (api === "callback") pipeline(source, gen, output, complete);
  else pipelinePromise(source, gen, output).then(complete, complete);
  queueMicrotask(() => { source.push("x"); source.push("y"); source.push(null); });
  await turn();
  await turn();
  assert.deepEqual(results, ["done"]);
  assert.deepEqual(got, []);
}

// The canceled input is destroyed (and closes) before completion reports,
// and a synchronous cleanup error there does not flip the result.
for (const api of ["callback", "promise"]) {
  for (const destroyError of [false, true]) {
    const events = [];
    const failure = new Error("cleanup");
    const source = new Duplex({ writable: false, objectMode: true, read() {} });
    source._destroy = (error, cb) => { events.push("destroy"); cb(destroyError ? failure : error); };
    source.on("error", () => events.push("source-error"));
    source.on("close", () => events.push("close"));
    const output = new PassThrough({ objectMode: true });
    output.resume();
    const complete = error => events.push(error ? "callback:err" : "callback:done");
    const gen = async function* () { return; };
    if (api === "callback") pipeline(source, gen, output, complete);
    else pipelinePromise(source, gen, output).then(() => complete(null), complete);
    queueMicrotask(() => { source.push("x"); source.push("y"); source.push(null); });
    await turn();
    await turn();
    assert.equal(source.destroyed, true);
    assert.equal(source.closed, true);
    assert.ok(events.indexOf("destroy") < events.indexOf("callback:done"));
    assert.ok(events.indexOf("close") < events.indexOf("callback:done"));
  }
}
{
  const events = [];
  const source = new Duplex({ writable: false, objectMode: true, read() {} });
  source._destroy = (error, cb) => { events.push("destroy"); cb(error); };
  source.on("close", () => events.push("close"));
  const results = [];
  pipelinePromise(source, async function* () { return; })
    .then(() => { results.push("done"); events.push("callback:done"); }, error => results.push(error));
  queueMicrotask(() => { source.push("x"); source.push(null); });
  await turn();
  await turn();
  assert.deepEqual(results, ["done"]);
  assert.ok(events.indexOf("destroy") < events.indexOf("callback:done"));
  assert.ok(events.indexOf("close") < events.indexOf("callback:done"));
  assert.equal(source.destroyed, true);
  assert.equal(source.closed, true);
}

// Without a user error listener, the canceled source's cleanup error is
// absorbed by the retained teardown observer instead of going uncaught.
for (const api of ["callback", "promise"]) {
  const events = [];
  let uncaught = null;
  const onUncaught = error => { uncaught = error; events.push("uncaught"); };
  process.once("uncaughtException", onUncaught);
  const failure = new Error("cleanup");
  const source = new Duplex({ writable: false, objectMode: true, read() {} });
  source._destroy = (_error, cb) => { events.push("destroy"); cb(failure); };
  source.on("close", () => events.push("close"));
  const output = new PassThrough({ objectMode: true });
  output.resume();
  const complete = error => events.push(error ? "callback:err" : "callback:done");
  const gen = async function* () { return; };
  if (api === "callback") pipeline(source, gen, output, complete);
  else pipelinePromise(source, gen, output).then(() => complete(null), complete);
  queueMicrotask(() => { source.push("x"); source.push(null); });
  await turn();
  await turn();
  process.removeListener("uncaughtException", onUncaught);
  assert.equal(uncaught, null);
  assert.equal(source.destroyed, true);
  assert.equal(source.closed, true);
  assert.ok(events.indexOf("close") < events.indexOf("callback:done"));
  assert.ok(events.includes("callback:done"));
}

// A one-shot readable reader that re-arms in a microtask still gets its
// EOF consumed after the final exact read.
{
  const s = new PassThrough();
  const seen = [];
  let callbackDone = false;
  let promiseDone = false;
  finished(s, error => { callbackDone = !error; });
  finishedPromise(s).then(() => { promiseDone = true; }, () => {});
  const arm = () => s.once("readable", () => {
    const chunk = s.read(1);
    if (chunk) seen.push(chunk.toString());
    queueMicrotask(arm);
  });
  arm();
  await turn();
  await Promise.resolve().then(() => { s.write("a"); s.end("b"); });
  await turn();
  await turn();
  assert.deepEqual(seen, ["a", "b"]);
  assert.equal(callbackDone, true);
  assert.equal(promiseDone, true);
  assert.equal(s.closed, true);
}

// A receiving stage that is already destroyed or closed cannot be piped
// to: pipeline throws synchronously (callback API) or rejects (promises).
for (const api of ["callback", "promise"]) {
  const dest = new PassThrough();
  dest._destroy = (_error, cb) => setImmediate(() => cb());
  dest.destroy();
  let code = null;
  if (api === "callback") {
    try { pipeline(Readable.from(["x"]), dest, () => {}); } catch (error) { code = error.code; }
  } else {
    try { await pipelinePromise(Readable.from(["x"]), dest); } catch (error) { code = error.code; }
  }
  assert.equal(code, "ERR_STREAM_UNABLE_TO_PIPE");
  assert.equal(dest.writableFinished, false);
}
{
  const mid = new Transform({
    transform(chunk, _encoding, cb) { cb(null, chunk); },
  });
  mid._destroy = (_error, cb) => setImmediate(() => cb());
  mid.destroy();
  const dest = new PassThrough();
  dest.resume();
  let code = null;
  try { await pipelinePromise(Readable.from(["x"]), mid, dest); } catch (error) { code = error.code; }
  assert.equal(code, "ERR_STREAM_UNABLE_TO_PIPE");
}

// A receiving stage that already finished (but was not destroyed) does not
// settle the pipeline early: the predecessor's completion is retained so
// the write-after-end error lands, while an empty source still succeeds.
for (const api of ["callback", "promise"]) {
  const dest = new PassThrough({ autoDestroy: false });
  dest.end("old");
  await turn();
  await turn();
  assert.equal(dest.writableFinished, true);
  const source = Readable.from((async function* () { await turn(); yield "newdata"; })());
  source.on("error", () => {});
  dest.on("error", () => {});
  const results = [];
  const complete = error => results.push(error?.code ?? "done");
  if (api === "callback") pipeline(source, dest, complete);
  else pipelinePromise(source, dest).then(() => complete(null), complete);
  await turn();
  await turn();
  await turn();
  assert.deepEqual(results, ["ERR_STREAM_WRITE_AFTER_END"]);
}
{
  const dest = new PassThrough({ autoDestroy: false });
  dest.end("old");
  await turn();
  await turn();
  const results = [];
  pipelinePromise(Readable.from([]), dest)
    .then(() => results.push("done"), error => results.push(error));
  await turn();
  await turn();
  assert.deepEqual(results, ["done"]);
}
{
  const dest = new PassThrough({ autoDestroy: false });
  dest.end("old");
  await turn();
  await turn();
  const source = Readable.from((async function* () { await new Promise(() => {}); yield "x"; })());
  const results = [];
  pipelinePromise(source, dest)
    .then(() => results.push("done"), error => results.push(error));
  await turn();
  await turn();
  assert.deepEqual(results, []);
  source.destroy();
  await turn();
}

// A stage that is already ending (ended but not finished, because its
// _flush is outstanding) also retains its predecessor: a source failure
// landing after the flush still decides the pipeline result.
for (const api of ["callback", "promise"]) {
  const failure = Object.assign(new Error("source failure"), { code: "SRC_FAIL" });
  const dest = new PassThrough({ autoDestroy: false, flush(cb) { setImmediate(cb); } });
  dest.end("old");
  assert.equal(dest.writableEnded, true);
  assert.equal(dest.writableFinished, false);
  const source = Readable.from((async function* () { await turn(); await turn(); await turn(); throw failure; })());
  source.on("error", () => {});
  dest.on("error", () => {});
  const results = [];
  const complete = error => results.push(error ?? "done");
  if (api === "callback") pipeline(source, dest, complete);
  else pipelinePromise(source, dest).then(() => complete(null), complete);
  for (let i = 0; i < 10; i++) await turn();
  assert.equal(results.length, 1, api);
  assert.equal(results[0], failure, api + " identity");
}
{ // ending dest + sync-empty source still succeeds
  const dest = new PassThrough({ autoDestroy: false, flush(cb) { setImmediate(cb); } });
  dest.end("old");
  assert.equal(dest.writableFinished, false);
  const results = [];
  pipelinePromise(Readable.from([]), dest).then(() => results.push("done"), e => results.push(e));
  for (let i = 0; i < 6; i++) await turn();
  assert.deepEqual(results, ["done"]);
}
{ // ending dest + source that never ends/errors: not settled by dest finish alone
  const dest = new PassThrough({ autoDestroy: false, flush(cb) { setImmediate(cb); } });
  dest.end("old");
  const source = Readable.from((async function* () { await new Promise(() => {}); yield "x"; })());
  const results = [];
  pipelinePromise(source, dest).then(() => results.push("done"), e => results.push(e));
  for (let i = 0; i < 6; i++) await turn();
  assert.deepEqual(results, []);
  source.destroy();
  await turn();
}

// A receiving stage ended from outside after pipeline setup also
// retains its predecessor: the destination finishing first must not
// settle success ahead of a later source failure.
for (const api of ["callback", "promise"]) {
  const failure = Object.assign(new Error("source failure"), { code: "SRC_FAIL" });
  const dest = new PassThrough({ autoDestroy: false });
  const source = Readable.from((async function* () { yield "chunk"; await turn(); await turn(); throw failure; })());
  source.on("error", () => {});
  dest.on("error", () => {});
  const results = [];
  const complete = error => results.push(error ?? "done");
  if (api === "callback") pipeline(source, dest, complete);
  else pipelinePromise(source, dest).then(() => complete(null), complete);
  setImmediate(() => dest.end());
  for (let i = 0; i < 10; i++) await turn();
  assert.equal(results.length, 1, api);
  assert.equal(results[0], failure, api + " identity");
}
{ // control: no external end, the source failure decides as usual
  const failure = Object.assign(new Error("source failure"), { code: "SRC_FAIL" });
  const dest = new PassThrough({ autoDestroy: false });
  const source = Readable.from((async function* () { yield "chunk"; await turn(); await turn(); throw failure; })());
  source.on("error", () => {});
  dest.on("error", () => {});
  const results = [];
  pipelinePromise(source, dest).then(() => results.push("done"), error => results.push(error));
  for (let i = 0; i < 10; i++) await turn();
  assert.equal(results.length, 1);
  assert.equal(results[0], failure);
}
// A manual backpressure-respecting producer over a writable-only Duplex
// with a synchronous hook: the hook runs inline and drain still fires.
{
  const events = [];
  const sink = new Duplex({
    readable: false,
    highWaterMark: 0,
    write(chunk, _encoding, cb) { events.push("hook:" + chunk); cb(); },
  });
  sink.on("drain", () => events.push("drain"));
  const acceptedA = sink.write("a", () => events.push("cb:a"));
  const acceptedB = sink.write("b", () => events.push("cb:b"));
  await turn();
  await turn();
  assert.equal(acceptedA, true);
  assert.equal(acceptedB, true);
  assert.ok(events.indexOf("hook:a") >= 0);
  assert.ok(events.indexOf("hook:a") < events.indexOf("hook:b"));
  assert.ok(events.includes("cb:a"));
  assert.ok(events.includes("cb:b"));
}

// Writes stay synchronous with autoDestroy disabled: hook eligibility is
// independent of automatic cleanup.
for (const autoDestroy of [false, true]) {
  const pass = new PassThrough({ autoDestroy });
  pass.write("x");
  assert.equal(pass.read()?.toString(), "x");
  const transform = new Transform({
    autoDestroy,
    transform(chunk, _encoding, cb) { cb(null, chunk); },
  });
  transform.write("y");
  assert.equal(transform.read()?.toString(), "y");
  const duplex = new Duplex({
    autoDestroy,
    read() {},
    write(chunk, _encoding, cb) { this.push(chunk); cb(); },
  });
  duplex.write("z");
  assert.equal(duplex.read()?.toString(), "z");
}

// A zero highWaterMark writer still drains once it becomes empty, so a
// pipeline through it in flowing mode settles instead of stalling.
for (const api of ["callback", "promise"]) {
  const events = [];
  const sink = new Writable({
    highWaterMark: 0,
    write(chunk, _encoding, cb) { events.push("write:" + chunk); setImmediate(cb); },
  });
  sink.on("drain", () => events.push("drain"));
  sink.on("finish", () => events.push("finish"));
  const results = [];
  const complete = error => results.push(error ?? "done");
  if (api === "callback") pipeline(Readable.from(["a", "b"]), sink, complete);
  else pipelinePromise(Readable.from(["a", "b"]), sink).then(() => complete(null), complete);
  await turn();
  await turn();
  await turn();
  assert.deepEqual(results, ["done"]);
  assert.ok(events.includes("write:a"));
  assert.ok(events.includes("write:b"));
  assert.ok(events.includes("drain"));
  assert.ok(events.includes("finish"));
}

// With no readable side at all, the destination still owns its teardown.
for (const api of ["callback", "promise"]) {
  const failure = new Error("cleanup");
  let release;
  const s = new Duplex({
    readable: false,
    write(chunk, encoding, cb) { cb(); },
    destroy(error, cb) { release = cb; },
  });
  const results = [];
  const source = Readable.from(["abc"]);
  const complete = error => results.push(error);
  if (api === "callback") pipeline(source, s, complete);
  else pipelinePromise(source, s).then(complete, complete);
  await turn();
  assert.deepEqual(results, []);
  release(failure);
  await turn();
  assert.equal(results.length, 1);
  assert.equal(results[0], failure);
}

// A listener registered before finished() can start destruction during
// finish itself. Even after success, its queued error needs an observer.
for (const deferred of [false, true]) {
  const failure = new Error("cleanup");
  const s = new Writable({
    destroy(error, cb) {
      if (deferred) Promise.resolve().then(() => cb(failure));
      else cb(failure);
    },
  });
  const events = [];
  s.once("finish", () => s.destroy());
  s.on("close", () => events.push("close"));
  const cleanup = finished(s, error => events.push(error ?? "done"));
  s.end();
  await turn();
  assert.deepEqual(events, ["done", "close"]);
  assert.equal(s.errored, failure);
  assert.equal(s.listenerCount("error"), 1);
  cleanup();
  assert.equal(s.listenerCount("error"), 0);
}

// A later finish listener can fail a terminal Duplex. Only a flowing
// destination has already auto-closed by the promise continuation.
for (const api of ["callback", "promise"]) {
  for (const flowing of [false, true]) {
    for (const timing of ["sync", "promise", "tick"]) {
      const failure = new Error("teardown");
      const results = [];
      const s = new PassThrough();
      if (flowing) s.resume();
      const source = Readable.from(["abc"]);
      const complete = error => results.push(error ?? "ok");
      if (api === "callback") pipeline(source, s, complete);
      else pipelinePromise(source, s).then(complete, complete);
      s.once("finish", () => {
        if (timing === "promise") Promise.resolve().then(() => s.destroy(failure));
        else if (timing === "tick") process.nextTick(() => s.destroy(failure));
        else s.destroy(failure);
      });
      await turn();
      assert.equal(results.length, 1);
      assert.equal(results[0], flowing && timing !== "sync" ? "ok" : failure);
      assert.equal(s.closed, true);
    }
  }
}

// Writable-only destinations must observe destruction from either side
// of the pipeline's finish listener, including with no public close event.
for (const Stream of [Writable, Duplex]) {
  for (const api of ["callback", "promise"]) {
    for (const earlier of [false, true]) {
      for (const emitClose of [false, true]) {
        const failure = new Error("teardown");
        const s = new Stream({ readable: false, emitClose, write(x, enc, cb) { cb(); } });
        const results = [];
        const fail = () => s.destroy(failure);
        const complete = error => results.push(error);
        if (earlier) s.once("finish", fail);
        const source = Readable.from(["abc"]);
        if (api === "callback") pipeline(source, s, complete);
        else pipelinePromise(source, s).then(complete, complete);
        if (!earlier) s.once("finish", fail);
        await turn();
        assert.equal(results.length, 1);
        assert.equal(results[0], failure);
      }
    }
  }
}

// Prepended listeners receive events but do not activate the initial read.
for (const prepend of ["prependListener", "prependOnceListener"]) {
  for (const activate of ["on", "once", "addListener", null]) {
    const s = new PassThrough();
    const events = [];
    s[prepend]("readable", () => events.push("first"));
    if (activate) s[activate]("readable", () => events.push("second"));
    finished(s, error => events.push(error ?? "done"));
    finishedPromise(s).then(() => events.push("promise"));
    s.end();
    await turn();
    assert.deepEqual(events, activate ? ["first", "second", "done", "promise"] : ["first"]);
    if (!activate) s.read(0);
  }
}

// Node updates readable listening on the next tick. Replacing a listener
// in the same turn does not schedule an extra initial read.
for (const remove of ["removeListener", "off", "removeAllListeners", "all"]) {
  for (const timing of ["same", "later", "beforeEnd"]) {
    const s = new PassThrough();
    const listener = () => {};
    s.on("readable", listener);
    await turn();
    if (remove === "all") s.removeAllListeners();
    else if (remove === "removeAllListeners") s.removeAllListeners("readable");
    else s[remove]("readable", listener);
    if (timing !== "same") await turn();
    const events = [];
    finished(s, error => events.push(error ?? "callback"));
    finishedPromise(s).then(() => events.push("promise"));
    if (timing !== "beforeEnd") s.end();
    s.on("readable", listener);
    if (timing === "beforeEnd") s.end();
    await turn();
    assert.deepEqual(events, timing === "later" ? ["callback", "promise"] : []);
    if (!s.closed) s.read(0);
  }
}

// An explicit read and a replacement listener can both encounter EOF
// in _write, before any finalizer. A later job cannot supply it.
for (const mode of ["sync", "afterCallback", "delayed", "replace", "before"]) {
  const s = new Duplex({
    read() {},
    write(x, enc, cb) {
      if (mode === "delayed") return queueMicrotask(() => { this.push(null); cb(); });
      if (mode === "afterCallback") { cb(); this.push(null); return; }
      this.push(null);
      cb();
    },
  });
  const listener = () => {};
  if (mode === "replace") {
    s.on("readable", listener);
    await turn();
    s.off("readable", listener);
    await turn();
  }
  const events = [];
  s.on("finish", () => events.push("finish"));
  s.on("end", () => events.push("end"));
  finished(s, error => events.push(error ?? "callback"));
  finishedPromise(s).then(() => events.push("promise"));
  if (mode === "before") s.read(0);
  s.end("x");
  if (mode === "replace") s.on("readable", listener);
  else if (mode !== "before") s.read(0);
  await turn();
  const complete = mode !== "delayed" && mode !== "before";
  assert.deepEqual(events, complete ? ["finish", "end", "callback", "promise"] : ["finish"], mode);
  if (!complete) s.read(0);
}

// A transform can submit work from inside its hook, even after cb().
// Buffered successors must stay visible until the hook returns.
{
  const calls = [];
  const s = new Transform({
    transform(x, enc, cb) {
      calls.push(String(x));
      if (String(x) === "a") {
        this.write("b");
        cb();
        this.write("c");
        this.end(() => calls.push("done"));
      } else cb();
    },
  });
  s.write("a");
  await turn();
  assert.deepEqual(calls, ["a", "b", "c", "done"]);
  assert.equal(s.writableFinished, true);
  s.resume();
}

// A synchronous failure owns its write callback even if destroy replaces
// the emitted error before that callback is delivered.
{
  const failure = new Error("write");
  const cleanup = new Error("cleanup");
  const events = [];
  const s = new Transform({ transform(x, enc, cb) { cb(failure); } });
  s.on("error", error => events.push(error));
  assert.equal(s.write("x", error => events.push(error)), false);
  assert.equal(s.errored, failure);
  assert.deepEqual(events, []);
  s.destroy(cleanup);
  await turn();
  assert.equal(s.errored, failure);
  assert.deepEqual(events, [failure, cleanup]);
}

// Inspecting dispatch eligibility must not invoke user accessors.
{
  let gets = 0;
  class Filter extends Transform {
    get _transform() {
      gets++;
      return (x, enc, cb) => cb();
    }
  }
  const s = new Filter();
  s.end("x");
  await turn();
  assert.equal(gets, 1);
  assert.equal(s.writableFinished, true);
  s.resume();
}

// A full output buffer defers write retirement internally. A once listener
// that drains it can still observe synchronous EOF, but not an async flush.
for (const objectMode of [false, true]) {
  for (const asyncFlush of [false, true]) {
    const events = [];
    const s = new PassThrough({
      highWaterMark: 1,
      objectMode,
      flush: asyncFlush ? cb => setImmediate(cb) : undefined,
    });
    s.once("readable", () => events.push(String(s.read())));
    for (const event of ["finish", "end", "close"]) s.on(event, () => events.push(event));
    finished(s, error => events.push(error ?? "callback"));
    finishedPromise(s).then(() => events.push("promise"));
    await turn();
    s.end("x");
    await turn();
    await turn();
    if (asyncFlush) {
      assert.deepEqual(events, ["x", "finish"]);
      s.read(0);
      await turn();
    }
    assert.deepEqual(events, ["x", "finish", "end", "close", "callback", "promise"]);
    assert.equal(s.listenerCount("readable"), 0);
  }
}

// A queued hook runs inside write completion, after end() has accepted
// its callback. The callback can install the only error listener.
for (const stage of ["flush", "final"]) {
  const failure = new Error(stage);
  const events = [];
  const fail = cb => { cb(failure); events.push("returned"); };
  const write = (chunk, enc, cb) => setImmediate(cb);
  const s = stage === "flush" ? new Transform({ transform: write, flush: fail })
    : new Duplex({ read() {}, write, final: fail });
  s.on("close", () => events.push("close"));
  s.end("x", error => {
    events.push(error);
    s.on("error", reason => events.push(reason));
  });
  await turn();
  await turn();
  assert.deepEqual(events, [failure, "returned", failure, "close"]);
  assert.equal(s.writableFinished, false);
}

// Writing a full buffer must report pressure before notifying readers.
{
  const s = new Transform({ highWaterMark: 1, transform(x, enc, cb) { cb(null, x); } });
  const events = [];
  s.on("readable", () => {
    const chunk = s.read();
    if (chunk) events.push(String(chunk));
  });
  assert.equal(s.write("x"), false);
  assert.deepEqual(events, []);
  await turn();
  assert.deepEqual(events, ["x"]);
  s.end();
}

// The synchronous write callback is delivered before end cancellation,
// even if the transform destroys itself before write() returns.
{
  const events = [];
  const s = new Transform({ transform(x, enc, cb) { cb(); this.destroy(); } });
  s.on("close", () => events.push("close"));
  assert.equal(s.write("x", () => events.push("write")), false);
  s.end(error => events.push(error?.code));
  await turn();
  assert.deepEqual(events, ["write", "ERR_STREAM_DESTROYED", "close"]);
}

// Empty EOF that had no reader still owes one asynchronous notification.
for (const resume of [false, true]) {
  const s = new Duplex({ read() {} });
  s.end();
  s.push(null);
  await turn();
  if (resume) s.resume();
  let resolved = false;
  once(s, "readable").then(() => { resolved = true; });
  assert.equal(resolved, false);
  await turn();
  assert.equal(resolved, true);
  assert.equal(s.closed, true);
  assert.equal(s.listenerCount("readable"), 0);
  assert.equal(s.listenerCount("error"), 0);
}

// A timer's nested flush ticks precede a subscription in a later job.
// An earlier prepended observer must still get its one notification.
for (const early of [false, true]) {
  const events = [];
  let s;
  await new Promise(resolve => setTimeout(() => {
    s = new Transform({ flush(cb) { process.nextTick(() => process.nextTick(cb)); } });
    if (early) s.prependOnceListener("readable", () => events.push("early"));
    finished(s, error => events.push(error ?? "done"));
    s.end();
    queueMicrotask(() => s.on("readable", () => events.push("late")));
    setImmediate(resolve);
  }, 0));
  assert.equal(s.closed, true);
  assert.deepEqual(events, early ? ["early", "done"] : ["done"]);
  assert.equal(s.listenerCount("readable"), 1);
}

// Dispatch must not inspect the prototype chain or call replaceable
// reflection functions while deciding when to run a transform.
for (const key of ["getOwnPropertyDescriptor", "getPrototypeOf", "proxy"]) {
  const s = new Transform({ transform(x, enc, cb) { cb(null, x); } });
  const trap = () => { throw new Error("unexpected reflection"); };
  const original = Object[key];
  try {
    if (key === "proxy") new Proxy(s, { getPrototypeOf: trap }).write("x");
    else {
      Object[key] = trap;
      s.write("x");
    }
  } finally {
    if (key !== "proxy") Object[key] = original;
    s.destroy();
  }
}

// A custom PassThrough retains the user's transform and flush ordering.
for (const direct of [true, false]) {
  const events = [];
  const transform = (x, enc, cb) => { events.push("write"); cb(); };
  const flush = cb => { events.push("flush"); cb(); };
  const s = direct ? new PassThrough() : new PassThrough({ transform, flush });
  if (direct) { s._transform = transform; s._flush = flush; }
  s.write("x");
  events.push("returned");
  s.end();
  assert.deepEqual(events, ["write", "returned", "flush"]);
  s.resume();
}

// A synchronous flush failure wins over reentrant cleanup.
{
  const failure = new Error("flush");
  const s = new Transform({ flush(cb) { cb(failure); this.destroy(new Error("cleanup")); } });
  const results = [];
  finished(s, error => results.push(error));
  finishedPromise(s).catch(error => results.push(error));
  s.end(error => results.push(error));
  await turn();
  assert.deepEqual(results, [failure, failure, failure]);
  assert.equal(s.errored, failure);
  assert.equal(s.writableFinished, false);
}

// Activating flowing mode between writes must drain buffered output
// before exposing new output, and still complete both finished() APIs.
for (const objectMode of [false, true]) {
  const s = new PassThrough({ objectMode });
  const seen = [];
  const events = [];
  s.on("end", () => events.push("end"));
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  s.write("a");
  s.on("data", chunk => seen.push(chunk.toString()));
  s.end("b");
  await turn();
  await turn();
  assert.deepEqual(seen, ["a", "b"], objectMode);
  assert.ok(events.includes("end"), objectMode);
  assert.ok(events.includes("finish"), objectMode);
  assert.ok(events.includes("close"), objectMode);
  assert.ok(events.includes("callback"), objectMode);
  assert.ok(events.includes("promise"), objectMode);
  assert.equal(s.closed, true, objectMode);
}

// A read made while an asynchronous writer delivers its output must
// survive that write's callback and consume the EOF from finalization.
for (const kind of ["transform", "duplex"]) {
  const s = kind === "transform"
    ? new Transform({ transform(chunk, _encoding, cb) { setImmediate(() => cb(null, chunk)); } })
    : new Duplex({
        read() {},
        write(chunk, _encoding, cb) { setImmediate(() => { this.push(chunk); cb(); }); },
        final(cb) { this.push(null); cb(); },
      });
  const events = [];
  let delivered = null;
  s.on("end", () => events.push("end"));
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  s.once("readable", () => { delivered = s.read(); });
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  s.end("x");
  await turn();
  await turn();
  await turn();
  assert.equal(delivered?.toString(), "x", kind);
  assert.ok(events.includes("end"), kind);
  assert.ok(events.includes("finish"), kind);
  assert.ok(events.includes("close"), kind);
  assert.ok(events.includes("callback"), kind);
  assert.ok(events.includes("promise"), kind);
  assert.equal(s.closed, true, kind);
}

// A drain during a microtask-only flush reaches the EOF that the
// flush produces, but a tick/immediate flush still needs another read.
for (const defer of [
  cb => queueMicrotask(cb),
  cb => queueMicrotask(() => queueMicrotask(cb)),
  cb => { Promise.resolve().then(cb); },
]) {
  const s = new PassThrough({ flush(cb) { defer(cb); } });
  const events = [];
  let delivered = null;
  s.on("end", () => events.push("end"));
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  s.once("readable", () => { delivered = s.read(); });
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  await turn();
  await Promise.resolve().then(() => s.end("x"));
  await turn();
  await turn();
  await turn();
  assert.equal(delivered?.toString(), "x");
  assert.ok(events.includes("end"));
  assert.ok(events.includes("finish"));
  assert.ok(events.includes("close"));
  assert.ok(events.includes("callback"));
  assert.ok(events.includes("promise"));
  assert.equal(s.closed, true);
  assert.equal(s.listenerCount("readable"), 0);
}
for (const defer of [cb => setImmediate(cb), cb => process.nextTick(cb)]) {
  const s = new PassThrough({ flush(cb) { defer(cb); } });
  const events = [];
  let delivered = null;
  s.on("end", () => events.push("end"));
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  s.once("readable", () => { delivered = s.read(); });
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  await turn();
  await Promise.resolve().then(() => s.end("x"));
  await turn();
  await turn();
  await turn();
  assert.equal(delivered?.toString(), "x");
  assert.deepEqual(events, ["finish"]);
  assert.equal(s.closed, false);
  s.read(0);
  await turn();
  await turn();
  assert.ok(events.includes("end"));
  assert.ok(events.includes("close"));
  assert.ok(events.includes("callback"));
  assert.ok(events.includes("promise"));
  assert.equal(s.closed, true);
}

// The same drain reaches EOF from a Duplex finalizer that pushes
// null from a microtask, whether that push precedes its callback.
for (const beforeCallback of [true, false]) {
  const s = new Duplex({
    read() {},
    write(chunk, _encoding, cb) { this.push(chunk); cb(); },
    final(cb) {
      if (beforeCallback) queueMicrotask(() => { this.push(null); cb(); });
      else { cb(); queueMicrotask(() => this.push(null)); }
    },
  });
  const events = [];
  let delivered = null;
  s.on("end", () => events.push("end"));
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  s.once("readable", () => { delivered = s.read(); });
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  await turn();
  await Promise.resolve().then(() => s.end("x"));
  await turn();
  await turn();
  await turn();
  assert.equal(delivered?.toString(), "x", beforeCallback);
  assert.ok(events.includes("end"), beforeCallback);
  assert.ok(events.includes("finish"), beforeCallback);
  assert.ok(events.includes("close"), beforeCallback);
  assert.ok(events.includes("callback"), beforeCallback);
  assert.ok(events.includes("promise"), beforeCallback);
  assert.equal(s.closed, true, beforeCallback);
}

// A drain sealed by a data push inside the finalizer's own macrotask
// invocation also reaches an EOF pushed later in that same invocation,
// after cb(): the final callback must not erase a same-invocation seal,
// and a sealed drain is not consumable from a later checkpoint.
{
  const s = new Duplex({
    read() {},
    final(cb) {
      setImmediate(() => {
        this.push("x");
        cb();
        this.push(null);
      });
    },
  });
  const events = [];
  let delivered = null;
  s.on("end", () => events.push("end"));
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  s.once("readable", () => { delivered = s.read(); });
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  s.end();
  await turn();
  await turn();
  await turn();
  await turn();
  assert.equal(delivered?.toString(), "x");
  assert.ok(events.includes("end"));
  assert.ok(events.includes("finish"));
  assert.ok(events.includes("close"));
  assert.ok(events.includes("callback"));
  assert.ok(events.includes("promise"));
  assert.equal(s.closed, true);
}
{
  // The same EOF from a later macrotask does not consume the seal.
  const s = new Duplex({
    read() {},
    final(cb) {
      setImmediate(() => {
        this.push("x");
        cb();
        setImmediate(() => this.push(null));
      });
    },
  });
  const events = [];
  let delivered = null;
  s.on("end", () => events.push("end"));
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  s.once("readable", () => { delivered = s.read(); });
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  s.end();
  await turn();
  await turn();
  await turn();
  await turn();
  assert.equal(delivered?.toString(), "x");
  assert.deepEqual(events, ["finish"]);
  assert.equal(s.closed, false);
  s.read(0);
  await turn();
  await turn();
  assert.ok(events.includes("end"));
  assert.ok(events.includes("close"));
  assert.ok(events.includes("callback"));
  assert.ok(events.includes("promise"));
  assert.equal(s.closed, true);
}

// Output produced after the writable side finished seals its drain
// the same way: a same-invocation EOF after cb() is consumed, while
// an EOF from a later macrotask still needs an explicit read.
for (const sameTurn of [true, false]) {
  const s = new Duplex({ read() {} });
  const events = [];
  let delivered = null;
  s.on("end", () => events.push("end"));
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  s.once("readable", () => { delivered = s.read(); });
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  s.end();
  await turn();
  await turn();
  assert.deepEqual(events, ["finish"]);
  assert.equal(s.writableFinished, true);
  setImmediate(() => {
    s.push("x");
    if (sameTurn) s.push(null);
    else setImmediate(() => s.push(null));
  });
  await turn();
  await turn();
  await turn();
  assert.equal(delivered?.toString(), "x", String(sameTurn));
  if (sameTurn) {
    assert.ok(events.includes("end"), String(sameTurn));
    assert.ok(events.includes("close"), String(sameTurn));
    assert.ok(events.includes("callback"), String(sameTurn));
    assert.ok(events.includes("promise"), String(sameTurn));
    assert.equal(s.closed, true, String(sameTurn));
  } else {
    assert.deepEqual(events, ["finish"], String(sameTurn));
    assert.equal(s.closed, false, String(sameTurn));
    s.read(0);
    await turn();
    await turn();
    assert.ok(events.includes("end"), String(sameTurn));
    assert.ok(events.includes("close"), String(sameTurn));
    assert.ok(events.includes("callback"), String(sameTurn));
    assert.ok(events.includes("promise"), String(sameTurn));
    assert.equal(s.closed, true, String(sameTurn));
  }
}

// With async hooks assigning per-reaction execution IDs, a drain
// sealed in one promise reaction still reaches an EOF from the next
// reaction of the same microtask checkpoint; an EOF from a later
// macrotask still expires it.
for (const sameCheckpoint of [true, false]) {
  const hook = createHook({});
  hook.enable();
  try {
    const s = new Duplex({
      read() {},
      final(cb) {
        Promise.resolve().then(() => {
          this.push("x");
          if (sameCheckpoint) {
            Promise.resolve().then(() => { this.push(null); cb(); });
          } else {
            cb();
            setImmediate(() => this.push(null));
          }
        });
      },
    });
    const events = [];
    let delivered = null;
    s.on("end", () => events.push("end"));
    s.on("finish", () => events.push("finish"));
    s.on("close", () => events.push("close"));
    s.once("readable", () => { delivered = s.read(); });
    finished(s, error => events.push(error ? "callback-error" : "callback"));
    finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
    await turn();
    s.end();
    await turn();
    await turn();
    await turn();
    await turn();
    assert.equal(delivered?.toString(), "x", String(sameCheckpoint));
    if (sameCheckpoint) {
      assert.ok(events.includes("end"), String(sameCheckpoint));
      assert.ok(events.includes("close"), String(sameCheckpoint));
      assert.ok(events.includes("callback"), String(sameCheckpoint));
      assert.ok(events.includes("promise"), String(sameCheckpoint));
      assert.equal(s.closed, true, String(sameCheckpoint));
    } else {
      assert.deepEqual(events, ["finish"], String(sameCheckpoint));
      assert.equal(s.closed, false, String(sameCheckpoint));
      s.read(0);
      await turn();
      await turn();
      assert.ok(events.includes("end"), String(sameCheckpoint));
      assert.ok(events.includes("callback"), String(sameCheckpoint));
      assert.ok(events.includes("promise"), String(sameCheckpoint));
      assert.equal(s.closed, true, String(sameCheckpoint));
    }
  } finally {
    hook.disable();
  }
}

// A sized-read loop's final empty read seals the drain for an EOF
// produced in the same delivery: the exact-sized successful read
// skips the drain mark, so the empty read must record it instead.
for (const sameDelivery of [true, false]) {
  const s = new Duplex({
    read() {},
    final(cb) {
      setImmediate(() => {
        this.push("x");
        if (sameDelivery) this.push(null);
        cb();
        if (!sameDelivery) setImmediate(() => this.push(null));
      });
    },
  });
  const events = [];
  let delivered = null;
  s.on("end", () => events.push("end"));
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  s.once("readable", () => {
    delivered = "";
    let chunk;
    while ((chunk = s.read(1)) !== null) delivered += chunk.toString();
  });
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  s.end();
  await turn();
  await turn();
  await turn();
  await turn();
  assert.equal(delivered, "x", String(sameDelivery));
  if (sameDelivery) {
    assert.ok(events.includes("end"), String(sameDelivery));
    assert.ok(events.includes("close"), String(sameDelivery));
    assert.ok(events.includes("callback"), String(sameDelivery));
    assert.ok(events.includes("promise"), String(sameDelivery));
    assert.equal(s.closed, true, String(sameDelivery));
  } else {
    assert.deepEqual(events, ["finish"], String(sameDelivery));
    assert.equal(s.closed, false, String(sameDelivery));
    s.read(0);
    await turn();
    await turn();
    assert.ok(events.includes("end"), String(sameDelivery));
    assert.ok(events.includes("close"), String(sameDelivery));
    assert.ok(events.includes("callback"), String(sameDelivery));
    assert.ok(events.includes("promise"), String(sameDelivery));
    assert.equal(s.closed, true, String(sameDelivery));
  }
}

// A drain during the last write's own delivery seals even with no
// finalizer in flight: ended is set but no finalization flag is, and
// the EOF pushed later in that same write invocation still consumes.
for (const sameTurn of [true, false]) {
  const s = new Duplex({
    read() {},
    write(chunk, _encoding, cb) {
      setImmediate(() => {
        this.push(chunk);
        cb();
        if (sameTurn) this.push(null);
        else setImmediate(() => this.push(null));
      });
    },
  });
  const events = [];
  let delivered = null;
  s.on("end", () => events.push("end"));
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  s.once("readable", () => { delivered = s.read(); });
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  s.end("x");
  await turn();
  await turn();
  await turn();
  await turn();
  assert.equal(delivered?.toString(), "x", String(sameTurn));
  if (sameTurn) {
    assert.ok(events.includes("end"), String(sameTurn));
    assert.ok(events.includes("close"), String(sameTurn));
    assert.ok(events.includes("callback"), String(sameTurn));
    assert.ok(events.includes("promise"), String(sameTurn));
    assert.equal(s.closed, true, String(sameTurn));
  } else {
    assert.deepEqual(events, ["finish"], String(sameTurn));
    assert.equal(s.closed, false, String(sameTurn));
    s.read(0);
    await turn();
    await turn();
    assert.ok(events.includes("end"), String(sameTurn));
    assert.ok(events.includes("callback"), String(sameTurn));
    assert.ok(events.includes("promise"), String(sameTurn));
    assert.equal(s.closed, true, String(sameTurn));
  }
}

// A drain sealed inside a synchronous user resource scope still
// matches the EOF pushed after the scope exits: delivery identity
// is the host invocation, not the entered scope's resource id.
for (const mode of ["scope-push", "cb-outside-scope", "separate-eof"]) {
  const resource = new AsyncResource("probe");
  const s = new Duplex({
    read() {},
    final(cb) {
      setImmediate(() => {
        resource.runInAsyncScope(() => {
          this.push("x");
          if (mode === "cb-outside-scope") return;
          if (mode === "separate-eof") setImmediate(() => this.push(null));
          else this.push(null);
          cb();
        });
        if (mode === "cb-outside-scope") { this.push(null); cb(); }
      });
    },
  });
  const events = [];
  let delivered = null;
  s.on("end", () => events.push("end"));
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  s.once("readable", () => { delivered = s.read(); });
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  s.end();
  await turn();
  await turn();
  await turn();
  await turn();
  assert.equal(delivered?.toString(), "x", mode);
  if (mode === "separate-eof") {
    assert.deepEqual(events, ["finish"], mode);
    assert.equal(s.closed, false, mode);
    s.read(0);
    await turn();
    await turn();
  }
  assert.ok(events.includes("end"), mode);
  assert.ok(events.includes("close"), mode);
  assert.ok(events.includes("callback"), mode);
  assert.ok(events.includes("promise"), mode);
  assert.equal(s.closed, true, mode);
}

// Successive firings of one interval are distinct invocations: a
// drain sealed on the first firing does not accept the EOF pushed
// on the second, so a later destroy still reports its failure.
{
  const failure = new Error("failure-3");
  const events = [];
  let handle;
  let firing = 0;
  const s = new Duplex({
    read() {},
    final(cb) {
      handle = setInterval(() => {
        firing++;
        if (firing === 1) { this.push("x"); cb(); }
        else if (firing === 2) this.push(null);
        else { clearInterval(handle); this.destroy(failure); }
      }, 5);
    },
  });
  s.on("end", () => events.push("end"));
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  s.once("readable", () => { s.read(); });
  let finishedResult = "pending";
  let promiseResult = "pending";
  finished(s, error => { finishedResult = error ?? null; });
  finishedPromise(s).then(() => { promiseResult = null; }, error => { promiseResult = error; });
  s.end();
  await new Promise(resolve => setTimeout(resolve, 40));
  await turn();
  assert.ok(!events.includes("end"));
  assert.equal(s.errored, failure);
  assert.equal(finishedResult, failure);
  assert.equal(promiseResult, failure);
  assert.ok(events.includes("close"));
  clearInterval(handle);
}

// Without async hooks, promise reactions install no frame, so each
// reaction's delivery identity is its own job: a drain sealed in a
// reaction queued by one macrotask does not accept EOF pushed from
// a reaction queued by another. A later destroy still reports.
for (const separate of [true, false]) {
  const failure = new Error("failure");
  const events = [];
  const s = new Duplex({
    read() {},
    final(cb) {
      if (separate) {
        setImmediate(() => Promise.resolve().then(() => { this.push("x"); cb(); }));
        setImmediate(() => Promise.resolve().then(() => {
          this.push(null);
          setImmediate(() => this.destroy(failure));
        }));
      } else {
        setImmediate(() => Promise.resolve().then(() => { this.push("x"); this.push(null); cb(); }));
      }
    },
  });
  s.on("end", () => events.push("end"));
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  s.once("readable", () => { s.read(); });
  let finishedResult = "pending";
  finished(s, error => { finishedResult = error ?? null; });
  s.end();
  await turn();
  await turn();
  await turn();
  await turn();
  await turn();
  await turn();
  if (separate) {
    assert.ok(!events.includes("end"), String(separate));
    assert.equal(s.errored, failure, String(separate));
    assert.equal(finishedResult, failure, String(separate));
  } else {
    assert.ok(events.includes("end"), String(separate));
    assert.equal(s.closed, true, String(separate));
    assert.equal(finishedResult, null, String(separate));
  }
}

// A delivery read recorded before finalization reaches EOF through
// a microtask-only flush, but not through a tick/immediate flush.
for (const defer of [
  cb => queueMicrotask(cb),
  cb => queueMicrotask(() => queueMicrotask(cb)),
  cb => { Promise.resolve().then(cb); },
]) {
  const s = new Transform({
    transform(chunk, _encoding, cb) { queueMicrotask(() => cb(null, chunk)); },
    flush(cb) { defer(cb); },
  });
  const events = [];
  let delivered = null;
  s.on("end", () => events.push("end"));
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  s.once("readable", () => { delivered = s.read(); });
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  await turn();
  await Promise.resolve().then(() => s.end("x"));
  await turn();
  await turn();
  await turn();
  assert.equal(delivered?.toString(), "x");
  assert.ok(events.includes("end"));
  assert.ok(events.includes("finish"));
  assert.ok(events.includes("close"));
  assert.ok(events.includes("callback"));
  assert.ok(events.includes("promise"));
  assert.equal(s.closed, true);
  assert.equal(s.listenerCount("readable"), 0);
}
for (const defer of [cb => setImmediate(cb), cb => process.nextTick(cb)]) {
  const s = new Transform({
    transform(chunk, _encoding, cb) { queueMicrotask(() => cb(null, chunk)); },
    flush(cb) { defer(cb); },
  });
  const events = [];
  let delivered = null;
  s.on("end", () => events.push("end"));
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  s.once("readable", () => { delivered = s.read(); });
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  await turn();
  await Promise.resolve().then(() => s.end("x"));
  await turn();
  await turn();
  await turn();
  assert.equal(delivered?.toString(), "x");
  assert.deepEqual(events, ["finish"]);
  assert.equal(s.closed, false);
  s.read(0);
  await turn();
  await turn();
  assert.ok(events.includes("end"));
  assert.ok(events.includes("close"));
  assert.ok(events.includes("callback"));
  assert.ok(events.includes("promise"));
  assert.equal(s.closed, true);
}

// The same delivery read reaches EOF from a Duplex finalizer that
// pushes null from a microtask after asynchronous write delivery.
{
  const s = new Duplex({
    read() {},
    write(chunk, _encoding, cb) { queueMicrotask(() => { this.push(chunk); cb(); }); },
    final(cb) { queueMicrotask(() => { this.push(null); cb(); }); },
  });
  const events = [];
  let delivered = null;
  s.on("end", () => events.push("end"));
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  s.once("readable", () => { delivered = s.read(); });
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  await turn();
  await Promise.resolve().then(() => s.end("x"));
  await turn();
  await turn();
  await turn();
  assert.equal(delivered?.toString(), "x");
  assert.ok(events.includes("end"));
  assert.ok(events.includes("finish"));
  assert.ok(events.includes("close"));
  assert.ok(events.includes("callback"));
  assert.ok(events.includes("promise"));
  assert.equal(s.closed, true);
  assert.equal(s.listenerCount("readable"), 0);
}

// A listener subscribed after output was buffered is woken about
// that output before a deferred flush produces EOF. A one-shot
// exact read still leaves EOF for an explicit read, as in Node.
for (const once of [false, true]) {
  const s = new PassThrough({ flush(cb) { setImmediate(cb); } });
  const events = [];
  let delivered = null;
  let wakes = 0;
  s.on("end", () => events.push("end"));
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  s.write("x");
  s.end("y");
  queueMicrotask(() => {
    const listener = () => {
      wakes++;
      const chunk = s.read(2);
      if (chunk !== null) delivered = chunk;
    };
    if (once) s.once("readable", listener);
    else s.on("readable", listener);
  });
  await turn();
  await turn();
  await turn();
  assert.equal(delivered?.toString(), "xy", String(once));
  if (once) {
    assert.equal(wakes, 1, String(once));
    assert.equal(s.closed, false, String(once));
    s.read(0);
  } else {
    assert.ok(wakes >= 1, String(once));
    assert.ok(events.includes("end"), String(once));
    assert.ok(events.includes("close"), String(once));
    assert.ok(events.includes("callback"), String(once));
    assert.ok(events.includes("promise"), String(once));
    assert.equal(s.closed, true, String(once));
    assert.equal(s.readableLength, 0, String(once));
  }
  await turn();
  await turn();
  assert.equal(s.closed, true, String(once));
}

// Buffered output alone wakes a late subscriber exactly once, and a
// partial read does not replay the remaining bytes.
{
  const s = new PassThrough();
  let wakes = 0;
  let delivered = null;
  s.write("xy");
  queueMicrotask(() => s.on("readable", () => { wakes++; delivered = s.read(1); }));
  await turn();
  await turn();
  assert.equal(wakes, 1);
  assert.equal(delivered?.toString(), "x");
  assert.equal(s.readableLength, 1);
  s.destroy();
}

// A fresh generic Duplex whose finalizer pushes output must not
// emit data before the chained .end() call returns.
for (const buffered of [false, true]) {
  const events = [];
  const seen = [];
  const s = new Duplex({
    read() {},
    write(chunk, _encoding, cb) { this.push(chunk); cb(); },
    final(cb) { this.push("x"); this.push("y"); this.push(null); cb(); },
  });
  if (buffered) s.write("a");
  s.on("data", chunk => { seen.push(chunk.toString()); events.push("data"); });
  s.on("end", () => events.push("end"));
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  s.end();
  events.push("returned");
  await turn();
  await turn();
  await turn();
  assert.equal(events[0], "returned", String(buffered));
  assert.deepEqual(seen, buffered ? ["a", "x", "y"] : ["x", "y"], String(buffered));
  assert.ok(events.includes("end"), String(buffered));
  assert.ok(events.includes("close"), String(buffered));
  assert.ok(events.includes("callback"), String(buffered));
  assert.ok(events.includes("promise"), String(buffered));
  assert.equal(s.closed, true, String(buffered));
}
{
  const events = [];
  const s = new Duplex({
    read() {},
    final(cb) { this.push("x"); this.push(null); cb(); },
  }).on("data", chunk => events.push("data:" + chunk)).end();
  s.on("end", () => events.push("end"));
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  await turn();
  await turn();
  assert.ok(events.includes("data:x"));
  assert.ok(events.includes("end"));
  assert.ok(events.includes("callback"));
  assert.ok(events.includes("promise"));
  assert.equal(s.closed, true);
}

// An active exact-sized reader gets a separate EOF wake-up when the
// finalizer runs behind an earlier write's queued notification.
{
  const s = new Duplex({
    read() {},
    write(chunk, _encoding, cb) { this.push(chunk); cb(); },
    final(cb) { this.push(null); cb(); },
  });
  const events = [];
  const chunks = [];
  s.on("end", () => events.push("end"));
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  s.on("readable", () => { const chunk = s.read(1); if (chunk !== null) chunks.push(chunk.toString()); });
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  await turn();
  s.end("x");
  await turn();
  await turn();
  await turn();
  assert.deepEqual(chunks, ["x"]);
  assert.ok(events.includes("end"));
  assert.ok(events.includes("finish"));
  assert.ok(events.includes("close"));
  assert.ok(events.includes("callback"));
  assert.ok(events.includes("promise"));
  assert.equal(s.closed, true);
}

// Without EOF, a one-shot exact read still waits for another read.
{
  const s = new Duplex({
    read() {},
    write(chunk, _encoding, cb) { this.push(chunk); cb(); },
    final(cb) { cb(); },
  });
  let delivered = null;
  s.once("readable", () => { delivered = s.read(1); });
  await turn();
  s.end("x");
  await turn();
  await turn();
  assert.equal(delivered?.toString(), "x");
  assert.equal(s.closed, false);
  s.destroy();
}

// An EOF pushed reentrantly by end() inside the active readable
// handler, before its exact read, is retained until that dispatch
// returns and then wakes the handler again to consume it.
for (const once of [false, true]) {
  const s = new PassThrough({ flush(cb) { cb(); } });
  const events = [];
  let wakes = 0;
  let delivered = null;
  const handler = () => {
    wakes++;
    events.push("readable");
    if (!s.writableEnded) s.end();
    const chunk = s.read(1);
    if (chunk !== null) { delivered = chunk; events.push("data:" + chunk.toString()); }
  };
  if (once) s.once("readable", handler);
  else s.on("readable", handler);
  for (const name of ["end", "finish", "close"]) s.on(name, () => events.push(name));
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  await turn();
  s.write("x");
  await turn();
  await turn();
  await turn();
  assert.equal(delivered?.toString(), "x", String(once));
  assert.ok(events.includes("finish"), String(once));
  if (once) {
    assert.equal(wakes, 1, String(once));
    assert.equal(s.closed, false, String(once));
    s.read(0);
    await turn();
    await turn();
  } else {
    assert.equal(wakes, 2, String(once));
    assert.ok(events.includes("end"), String(once));
    assert.ok(events.includes("close"), String(once));
    assert.ok(events.includes("callback"), String(once));
    assert.ok(events.includes("promise"), String(once));
  }
  assert.equal(s.closed, true, String(once));
}
{
  const s = new Duplex({
    read() {},
    write(chunk, _encoding, cb) { this.push(chunk); cb(); },
    final(cb) { this.push(null); cb(); },
  });
  const events = [];
  let delivered = null;
  s.on("readable", () => {
    events.push("readable");
    if (!s.writableEnded) s.end();
    const chunk = s.read(1);
    if (chunk !== null) delivered = chunk;
  });
  for (const name of ["end", "finish", "close"]) s.on(name, () => events.push(name));
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  await turn();
  s.write("x");
  await turn();
  await turn();
  await turn();
  assert.equal(delivered?.toString(), "x");
  assert.ok(events.includes("end"));
  assert.ok(events.includes("close"));
  assert.ok(events.includes("callback"));
  assert.ok(events.includes("promise"));
  assert.equal(s.closed, true);
}

// An already-active reader gets a separate EOF wake-up even when
// the same finalizer produced the data, once no initial read is
// pending to rescue the EOF afterwards.
for (const [data, size, expected, closed] of [
  ["x", 1, ["x", "eof"], true],
  ["xy", 1, ["x", "y"], false],
  ["xy", 2, ["xy", "eof"], true],
]) {
  const s = new Duplex({
    read() {},
    final(cb) { this.push(data); this.push(null); cb(); },
  });
  const values = [];
  const events = [];
  s.on("end", () => events.push("end"));
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  s.on("readable", () => {
    const chunk = s.read(size);
    values.push(chunk === null ? "eof" : chunk.toString());
  });
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  await turn();
  await turn();
  s.end();
  await turn();
  await turn();
  await turn();
  assert.deepEqual(values, expected, data + "/" + size);
  assert.equal(s.closed, closed, data + "/" + size);
  if (closed) {
    assert.ok(events.includes("callback"), data + "/" + size);
    assert.ok(events.includes("promise"), data + "/" + size);
  } else s.destroy();
}
{
  const s = new Duplex({
    read() {},
    final(cb) { this.push("x"); this.push(null); cb(); },
  });
  let wakes = 0;
  s.on("readable", () => { wakes++; });
  await turn();
  await turn();
  s.end();
  await turn();
  await turn();
  assert.equal(wakes, 2);
  assert.equal(s.closed, false);
  assert.equal(s.readableLength, 1);
  s.destroy();
}

// Output written reentrantly by a data listener during an active
// drain queues behind the buffered chunks instead of recursing
// into a nested drain that would overtake the in-flight chunk.
{
  const s = new PassThrough();
  const first = [];
  const second = [];
  const events = [];
  s.write("a");
  s.write("b");
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  s.on("data", chunk => {
    first.push(chunk.toString());
    if (chunk.toString() === "a") s.write("c");
  });
  s.on("data", chunk => second.push(chunk.toString()));
  await turn();
  await turn();
  assert.deepEqual(first, ["a", "b", "c"]);
  assert.deepEqual(second, ["a", "b", "c"]);
  s.end();
  await turn();
  await turn();
  assert.ok(events.includes("callback"));
  assert.ok(events.includes("promise"));
  assert.equal(s.closed, true);
}

// With nothing else buffered, a reentrant write still emits
// directly inside the running listener, as in Node.
{
  const s = new PassThrough();
  const first = [];
  const second = [];
  s.write("a");
  s.on("data", chunk => {
    first.push(chunk.toString());
    if (chunk.toString() === "a") s.write("c");
  });
  s.on("data", chunk => second.push(chunk.toString()));
  await turn();
  await turn();
  assert.deepEqual(first, ["a", "c"]);
  assert.deepEqual(second, ["c", "a"]);
  s.destroy();
}

// A drain made during the asynchronous flush callback's own data
// delivery reaches the EOF that same callback pushes next, even
// outside a microtask checkpoint.
for (const defer of [cb => setImmediate(cb), cb => process.nextTick(cb)]) {
  const s = new PassThrough({ flush(cb) { defer(() => cb(null, "last")); } });
  const events = [];
  let delivered = null;
  s.once("readable", () => { delivered = s.read(); });
  for (const name of ["end", "finish", "close"]) s.on(name, () => events.push(name));
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  s.end();
  await turn();
  await turn();
  await turn();
  assert.equal(delivered?.toString(), "last");
  assert.ok(events.includes("end"));
  assert.ok(events.includes("close"));
  assert.ok(events.includes("callback"));
  assert.ok(events.includes("promise"));
  assert.equal(s.closed, true);
}
{
  const s = new Duplex({
    read() {},
    final(cb) { setImmediate(() => { this.push("last"); this.push(null); cb(); }); },
  });
  const events = [];
  let delivered = null;
  s.once("readable", () => { delivered = s.read(); });
  for (const name of ["end", "finish", "close"]) s.on(name, () => events.push(name));
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  s.end();
  await turn();
  await turn();
  await turn();
  assert.equal(delivered?.toString(), "last");
  assert.ok(events.includes("end"));
  assert.ok(events.includes("close"));
  assert.ok(events.includes("callback"));
  assert.ok(events.includes("promise"));
  assert.equal(s.closed, true);
}

// A drain from an earlier write does not cross the asynchronous
// flush boundary on its own: EOF still waits for an explicit read.
{
  const s = new PassThrough({ flush(cb) { setImmediate(cb); } });
  const events = [];
  let delivered = null;
  s.once("readable", () => { delivered = s.read(); });
  for (const name of ["end", "finish", "close"]) s.on(name, () => events.push(name));
  finished(s, error => events.push(error ? "callback-error" : "callback"));
  finishedPromise(s).then(() => events.push("promise"), () => events.push("promise-error"));
  await turn();
  s.end("x");
  await turn();
  await turn();
  await turn();
  assert.equal(delivered?.toString(), "x");
  assert.deepEqual(events, ["finish"]);
  assert.equal(s.closed, false);
  s.read(0);
  await turn();
  await turn();
  assert.ok(events.includes("end"));
  assert.ok(events.includes("callback"));
  assert.ok(events.includes("promise"));
  assert.equal(s.closed, true);
}

// A finished() observer covering every enabled side waits for
// close on a one-sided Duplex, so asynchronous cleanup errors win.
for (const side of ["writable", "readable"]) {
  const failure = new Error("cleanup failed");
  const s = side === "writable"
    ? new Duplex({ read() {}, writable: false, destroy(_error, cb) { setImmediate(() => cb(failure)); } })
    : new Duplex({ read() {}, readable: false, destroy(_error, cb) { setImmediate(() => cb(failure)); } });
  let callback = "pending";
  let promise = "pending";
  finished(s, { [side]: false }, error => { callback = error ?? "ok"; });
  finishedPromise(s, { [side]: false }).then(() => { promise = "ok"; }, error => { promise = error; });
  if (side === "writable") { s.resume(); s.push(null); }
  else s.end();
  await turn();
  await turn();
  await turn();
  assert.equal(callback, failure, side);
  assert.equal(promise, failure, side);
  assert.equal(s.closed, true, side);
}

// Pipeline observes a writable-disabled source whole-stream, so
// its asynchronous cleanup error settles both pipeline APIs.
for (const api of ["callback", "promise"]) {
  const failure = new Error("cleanup failed");
  const source = new Duplex({
    read() {},
    writable: false,
    destroy(_error, cb) { setImmediate(() => cb(failure)); },
  });
  const dest = new PassThrough();
  const order = [];
  let result = "pending";
  source.on("error", () => order.push("source-error"));
  source.on("close", () => order.push("source-close"));
  const complete = error => { result = error ?? "ok"; order.push("pipeline"); };
  if (api === "callback") pipeline(source, dest, complete);
  else pipelinePromise(source, dest).then(complete, complete);
  source.push("data");
  source.push(null);
  await turn();
  await turn();
  await turn();
  await turn();
  assert.equal(result, failure, api);
  assert.ok(order.indexOf("pipeline") > order.indexOf("source-close"), api);
}

// Control: an enabled-writable source's late cleanup error does
// not reopen an already-completed pipeline.
{
  const failure = new Error("cleanup failed");
  const source = new Duplex({
    read() {},
    destroy(_error, cb) { setImmediate(() => cb(failure)); },
  });
  const dest = new PassThrough();
  dest.resume();
  let result = "pending";
  pipelinePromise(source, dest).then(
    () => { result = "ok"; },
    error => { result = error; },
  );
  source.push("data");
  source.push(null);
  await turn();
  await turn();
  await turn();
  await turn();
  assert.equal(result, "ok");
}

globalThis.passed = true;
