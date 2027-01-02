import assert from "node:assert/strict";
import { finished as finishedPromise } from "node:stream/promises";
import { Writable, Duplex, PassThrough, Transform, Readable, finished, pipeline } from "node:stream";

const turn = () => new Promise(resolve => setImmediate(resolve));
const flags = s => [s.writable, s.writableEnded, s.writableFinished, s.destroyed, s.closed, s.errored];
const done = [false, true, true, false, false, null];
const closed = [false, true, true, true, true, null];

for (const options of [{}, { emitClose: false }, { autoDestroy: false }]) {
  const events = [];
  const s = new Writable(options);
  s.on("finish", () => events.push(["finish", ...flags(s)]));
  s.on("close", () => events.push(["close", ...flags(s)]));
  finished(s, () => events.push(["finished", ...flags(s)]));
  s.end(error => events.push(["callback", error, ...flags(s)]));
  assert.deepEqual(flags(s), [false, true, false, false, false, null]);
  await turn();
  const expected = [["callback", null, ...done], ["finish", ...done]];
  const emitsClose = options.autoDestroy !== false && options.emitClose !== false;
  if (emitsClose) expected.push(["close", ...closed]);
  expected.push(["finished", ...(emitsClose ? closed : done)]);
  assert.deepEqual(events, expected);
  assert.deepEqual(flags(s), options.autoDestroy === false ? done : closed);
  assert.throws(() => s.write(null), { code: "ERR_STREAM_NULL_VALUES" });
  s.destroy();
  s.destroy();
  await turn();
  assert.equal(events.filter(e => e[0] === "close").length, options.emitClose === false ? 0 : 1);
}

// Binding or wrapping destroy does not give the caller ownership of close.
for (const Stream of [Writable, PassThrough]) {
  const events = [];
  const s = new Stream({
    destroy(error, cb) { events.push(["destroy", error]); cb(error); },
  });
  const destroy = s.destroy.bind(s);
  s.destroy = Stream === Writable ? destroy : error => destroy(error);
  if (Stream === PassThrough) s.resume();
  s.on("close", () => events.push("close"));
  finished(s, error => events.push([error ?? null, s.closed, s.destroyed]));
  finishedPromise(s).then(() => events.push("promise"));
  s.end();
  await turn();
  assert.deepEqual(events, [["destroy", null], "close", [null, true, true], "promise"]);
  s.destroy();
  await turn();
  assert.equal(events.length, 4);
}

// A successful final callback commits finish. The hook still has the
// opportunity to supply a destroy error before automatic cleanup.
for (const mode of ["sync", "async", "throw"]) {
  const failure = new Error("after final");
  const events = [];
  const s = new Writable({
    final(cb) {
      const complete = () => {
        cb();
        if (mode === "throw") throw failure;
        this.destroy(failure);
      };
      if (mode === "async") queueMicrotask(complete);
      else complete();
    },
    destroy(error, cb) { events.push(["destroy", error]); cb(error); },
  });
  s.on("finish", () => events.push("finish"));
  s.on("error", error => events.push(error));
  s.on("close", () => events.push("close"));
  let endResult;
  s.end(error => { endResult = error ?? null; });
  await turn();
  assert.deepEqual(events, [["destroy", failure], "finish", failure, "close"]);
  assert.equal(endResult, mode === "async" ? null : failure);
  assert.equal(s.errored, failure);
}

// A queued finalizer keeps its finish checkpoint: a destroy(error)
// queued by the hook after cb() runs before automatic destruction.
for (const asyncFinal of [false, true]) {
  const failure = new Error("boom-failure");
  const events = [];
  const s = new Writable({
    write(_chunk, _encoding, cb) { queueMicrotask(cb); },
    final(cb) {
      const complete = () => {
        cb();
        queueMicrotask(() => this.destroy(failure));
      };
      if (asyncFinal) queueMicrotask(complete);
      else complete();
    },
    destroy(error, cb) { events.push(["destroy-hook", error]); cb(error); },
  });
  s.on("finish", () => events.push("finish"));
  s.on("error", error => events.push(error));
  s.on("close", () => events.push("close"));
  let endResult = "pending";
  s.end("x", error => { endResult = error ?? null; });
  await turn();
  await turn();
  assert.ok(events.some(e => Array.isArray(e) && e[0] === "destroy-hook" && e[1] === failure), String(asyncFinal));
  assert.ok(events.indexOf(failure) > events.findIndex(e => Array.isArray(e) && e[0] === "destroy-hook"), String(asyncFinal));
  assert.ok(events.includes("finish"), String(asyncFinal));
  assert.ok(events.includes("close"), String(asyncFinal));
  assert.equal(endResult, null, String(asyncFinal));
  assert.equal(s.errored, failure, String(asyncFinal));
}

// The last write callback retires before a queued finalizer starts, so a
// destroy there cancels the finish instead of racing it.
for (const batched of [false, true]) {
  const failure = new Error("failure");
  const events = [];
  let finalRan = false;
  const options = {
    final(cb) { finalRan = true; cb(); },
    destroy(error, cb) { events.push("destroy-hook"); cb(error); },
  };
  if (batched) options.writev = (entries, cb) => { events.push("hook"); setImmediate(cb); };
  else options.write = (_chunk, _encoding, cb) => { events.push("hook"); setImmediate(cb); };
  const s = new Writable(options);
  s.on("finish", () => events.push("finish"));
  s.on("error", () => events.push("error"));
  let endResult = "pending";
  if (batched) s.cork();
  s.write("x", () => { events.push("write-cb"); s.destroy(failure); });
  if (batched) { s.write("y"); s.uncork(); }
  s.end(error => { endResult = error ?? null; });
  await turn();
  await turn();
  await turn();
  assert.equal(finalRan, false);
  assert.equal(endResult, failure);
  assert.ok(!events.includes("finish"));
  assert.ok(events.indexOf("write-cb") < events.indexOf("destroy-hook"));
}

// A finish queued reentrantly before cb() waits for the deferred write
// callback, so a destroy there still cancels _final and finish.
for (const Writer of [Writable, Duplex]) {
  const failure = new Error("failure");
  const events = [];
  let finalRan = false;
  const s = new Writer({
    read() {},
    write(_chunk, _encoding, cb) {
      events.push("hook");
      this.end(error => events.push("end-cb:" + (error?.message ?? "null")));
      cb();
      events.push("hook-after-cb");
    },
    final(cb) { finalRan = true; events.push("final"); cb(); },
  });
  s.on("finish", () => events.push("finish"));
  s.on("error", () => events.push("error"));
  let finishedResult = "pending";
  let finishedPromiseResult = "pending";
  finished(s, error => { finishedResult = error ?? null; });
  finishedPromise(s).then(() => { finishedPromiseResult = null; }, error => { finishedPromiseResult = error; });
  s.write("x", () => { events.push("write-cb"); s.destroy(failure); });
  await turn();
  await turn();
  await turn();
  assert.equal(finalRan, false);
  assert.ok(!events.includes("finish"));
  assert.equal(finishedResult, failure);
  assert.equal(finishedPromiseResult, failure);
  assert.ok(events.includes("end-cb:failure"));
  assert.ok(events.indexOf("hook-after-cb") < events.indexOf("write-cb"));
}

// Without the destroy, the reentrantly queued finish still proceeds
// after the write callback.
{
  const events = [];
  const s = new Writable({
    write(_chunk, _encoding, cb) { this.end(() => events.push("end-cb")); cb(); },
    final(cb) { events.push("final"); cb(); },
  });
  s.on("finish", () => events.push("finish"));
  let finishedResult = "pending";
  finished(s, error => { finishedResult = error ?? null; });
  s.write("x", () => events.push("write-cb"));
  await turn();
  await turn();
  await turn();
  assert.equal(finishedResult, null);
  assert.ok(events.includes("finish"));
  assert.ok(events.indexOf("write-cb") < events.indexOf("final"));
}

// Finish-held callbacks run only after write() returns, so a caller
// closing over the assignment of write()'s result does not hit the TDZ.
{
  const events = [];
  const s = new Writable({
    write(_chunk, _encoding, cb) { this.end(() => events.push("end-cb")); cb(); },
    final(cb) { events.push("final"); cb(); },
  });
  s.on("finish", () => events.push("finish"));
  let captured = "pending";
  let capturedErr = null;
  const ok = s.write("x", () => {
    try { captured = ok; } catch (err) { capturedErr = err; }
    events.push("write-cb");
  });
  events.push("write-returns:" + ok);
  await turn();
  await turn();
  await turn();
  assert.equal(capturedErr, null);
  assert.equal(captured, true);
  assert.ok(events.indexOf("write-returns:true") < events.indexOf("write-cb"));
  assert.ok(events.indexOf("write-cb") < events.indexOf("final"));
}

// A queued finalizer waits for the outer write's owed callback when a
// nested dispatch completes the next write: destroy in the outer
// callback cancels _final, while destroy in the nested write's own
// callback arrives after _final has committed.
for (const mode of ["outer-destroy", "nested-destroy", "outer-clean"]) {
  const failure = new Error("failure");
  const events = [];
  let releaseFirst;
  let finalRan = false;
  const s = new Writable({
    write(chunk, _encoding, cb) {
      events.push("hook:" + chunk.toString());
      if (chunk.toString() === "1") releaseFirst = cb;
      else cb();
    },
    final(cb) { finalRan = true; events.push("final"); cb(); },
  });
  s.on("finish", () => events.push("finish"));
  s.on("error", () => events.push("error"));
  let finishedResult = "pending";
  let finishedPromiseResult = "pending";
  finished(s, error => { finishedResult = error ?? null; });
  finishedPromise(s).then(() => { finishedPromiseResult = null; }, error => { finishedPromiseResult = error; });
  s.write("1", () => {
    events.push("cb1");
    if (mode === "outer-destroy") s.destroy(failure);
  });
  s.write("2", () => {
    events.push("cb2");
    if (mode === "nested-destroy") s.destroy(failure);
  });
  s.end();
  releaseFirst();
  await turn();
  await turn();
  await turn();
  if (mode === "nested-destroy") {
    assert.equal(finalRan, true, mode);
    assert.ok(events.includes("finish"), mode);
    assert.equal(finishedResult, null, mode);
    assert.equal(finishedPromiseResult, null, mode);
  } else if (mode === "outer-destroy") {
    assert.equal(finalRan, false, mode);
    assert.ok(!events.includes("finish"), mode);
    assert.equal(finishedResult, failure, mode);
    assert.equal(finishedPromiseResult, failure, mode);
  } else {
    assert.equal(finalRan, true, mode);
    assert.ok(events.includes("finish"), mode);
    assert.equal(finishedResult, null, mode);
    assert.ok(events.indexOf("cb1") < events.indexOf("final"), mode);
  }
}

// When the nested write hook destroys the stream after cb(), the
// cancellation path retires callbacks parked by finishAfterOuter
// instead of losing them behind the bypassed finish gate.
for (const destroyWhere of ["hook", "outer-callback"]) {
  const failure = new Error("failure");
  const calls = [];
  let releaseFirst;
  const s = new Writable({
    write(chunk, _encoding, cb) {
      if (chunk.toString() === "1") releaseFirst = cb;
      else if (destroyWhere === "hook") { cb(); s.destroy(failure); }
      else cb();
    },
    final(cb) { cb(); },
  });
  s.on("error", () => {});
  let finishedResult = "pending";
  finished(s, error => { finishedResult = error ?? null; });
  s.write("1", error => {
    calls.push(["cb1", error ?? null]);
    if (destroyWhere === "outer-callback") s.destroy(failure);
  });
  s.write("2", error => calls.push(["cb2", error ?? null]));
  s.end(() => calls.push(["end-cb"]));
  releaseFirst();
  await turn();
  await turn();
  await turn();
  assert.deepEqual(calls.map(([name]) => name).sort(), ["cb1", "cb2", "end-cb"].sort(), destroyWhere);
  assert.equal(calls[0][0], "cb1", destroyWhere);
  assert.equal(calls.find(([name]) => name === "cb2")?.[1] ?? null, null, destroyWhere);
  assert.equal(calls.filter(([name]) => name === "cb2").length, 1, destroyWhere);
  assert.equal(finishedResult, failure, destroyWhere);
}

// Sequential synchronous writes: a finish queued reentrantly by the
// second write waits for the first write's still-queued callback, but
// still runs ahead of the second write's own callback.
for (const mode of ["earlier-destroy", "own-destroy", "clean"]) {
  const failure = new Error("failure");
  const events = [];
  let finalRan = false;
  const s = new Writable({
    write(chunk, _encoding, cb) {
      events.push("hook:" + chunk.toString());
      if (chunk.toString() === "2") this.end(() => events.push("end-cb"));
      cb();
    },
    final(cb) { finalRan = true; events.push("final"); cb(); },
  });
  s.on("finish", () => events.push("finish"));
  s.on("error", () => events.push("error"));
  let finishedResult = "pending";
  finished(s, error => { finishedResult = error ?? null; });
  s.write("1", error => {
    events.push("cb1");
    if (mode === "earlier-destroy") s.destroy(failure);
  });
  s.write("2", error => {
    events.push("cb2");
    if (mode === "own-destroy") s.destroy(failure);
  });
  await turn();
  await turn();
  await turn();
  if (mode === "earlier-destroy") {
    assert.equal(finalRan, false, mode);
    assert.ok(!events.includes("finish"), mode);
    assert.equal(finishedResult, failure, mode);
    assert.ok(events.indexOf("cb1") < events.indexOf("cb2"), mode);
  } else {
    assert.equal(finalRan, true, mode);
    assert.ok(events.includes("finish"), mode);
    assert.equal(finishedResult, null, mode);
    assert.ok(events.indexOf("cb1") < events.indexOf("final"), mode);
    assert.ok(events.indexOf("final") < events.indexOf("cb2"), mode);
  }
}

// A deferred synchronous write callback that destroys the stream settles
// the accepted end callbacks with that error, even though finish committed.
for (const destroyError of [true, false]) {
  const failure = new Error("failure");
  const events = [];
  const s = new Writable({
    write(_chunk, _encoding, cb) { events.push("hook"); cb(); },
    final(cb) { events.push("final"); cb(); },
  });
  s.on("finish", () => events.push("finish"));
  s.on("error", () => events.push("error"));
  let endResult = "pending";
  let finishedResult = "pending";
  finished(s, error => { finishedResult = error ?? null; });
  s.write("x", () => { events.push("write-cb"); s.destroy(destroyError ? failure : undefined); });
  s.end(error => { endResult = error ?? null; });
  await turn();
  await turn();
  if (destroyError) {
    assert.equal(endResult, failure);
    assert.equal(s.errored, failure);
  } else {
    assert.equal(endResult?.code, "ERR_STREAM_DESTROYED");
  }
  assert.ok(events.includes("finish"));
  assert.equal(finishedResult, null);
}

// An end() submitted inside the still-running write callback, followed
// by destroy(error), settles that end callback with the destroy error
// even though _final already ran: the executing callback window counts
// as deferred for the finish snapshot.
for (const asyncWrite of [true, false]) {
  for (const mode of ["failure", "destroyed", "none"]) {
    const failure = new Error("failure");
    const events = [];
    const s = new Writable({
      write(_chunk, _encoding, cb) {
        events.push("hook");
        if (asyncWrite) setImmediate(cb); else cb();
      },
      final(cb) { events.push("final"); cb(); },
    });
    s.on("finish", () => events.push("finish"));
    s.on("error", () => events.push("error"));
    s.on("close", () => events.push("close"));
    let endResult = "pending";
    s.write("x", () => {
      events.push("write-cb");
      s.end(error => { endResult = error ?? null; events.push("end-cb"); });
      if (mode === "failure") s.destroy(failure);
      else if (mode === "destroyed") s.destroy();
    });
    await turn();
    await turn();
    await turn();
    if (mode === "failure") {
      assert.equal(endResult, failure, String(asyncWrite));
      assert.ok(events.includes("finish"));
    } else if (mode === "destroyed") {
      assert.equal(endResult?.code, "ERR_STREAM_DESTROYED", String(asyncWrite));
    } else {
      assert.equal(endResult, null, String(asyncWrite));
      assert.ok(events.includes("finish"));
    }
  }
}

// finished() observers registered inside the write callback of a
// destroyed emitClose:false stream settle after cleanup completes,
// even though a canceled finish entry was still queued at registration.
for (const mode of ["clean", "failure"]) {
  for (const registerFirst of mode === "failure" ? [false] : [false, true]) {
    const failure = new Error("failure");
    const results = [];
    const s = new Writable({
      emitClose: false,
      write(_chunk, _encoding, cb) { setImmediate(cb); },
      destroy(error, cb) { setImmediate(() => cb(error)); },
    });
    s.on("error", () => {});
    const register = () => {
      finished(s, { writable: true, readable: false }, error => results.push(error ?? null));
      finishedPromise(s, { writable: true, readable: false }).then(
        () => results.push(null), error => results.push(error));
    };
    s.write("x", () => {
      if (registerFirst) register();
      s.destroy(mode === "failure" ? failure : undefined);
      if (!registerFirst) register();
    });
    s.end();
    await turn();
    await turn();
    await turn();
    await turn();
    assert.equal(s.closed, true);
    assert.equal(results.length, 2, mode + ":" + registerFirst);
    if (mode === "failure") {
      assert.equal(results[0], failure);
      assert.equal(results[1], failure);
    } else {
      assert.deepEqual(results, [null, null], mode + ":" + registerFirst);
    }
  }
}

// finished() with { error: false } never registers the error
// listener, so the count is zero immediately and in the callback;
// the default keeps its handler through settlement (Node parity).
for (const errorOpt of [false, undefined, true]) {
  const s = new Writable({ write(_chunk, _encoding, cb) { cb(); } });
  let countInCallback = null;
  let callbackError = "pending";
  finished(s, errorOpt === undefined ? {} : { error: errorOpt }, error => {
    countInCallback = s.listenerCount("error");
    callbackError = error ?? null;
  });
  const immediate = s.listenerCount("error");
  s.end();
  await turn();
  await turn();
  await turn();
  assert.equal(immediate, errorOpt === false ? 0 : 1, String(errorOpt));
  assert.equal(countInCallback, errorOpt === false ? 0 : 1, String(errorOpt));
  assert.equal(callbackError, null, String(errorOpt));
  if (errorOpt === false) assert.throws(() => s.emit("error", new Error("late")));
}

// Finish-held callbacks count as outstanding work: observers attached
// synchronously after write()+destroy() wait for the async cleanup
// error instead of settling on the still-held callback's account.
for (const reentrantEnd of [true, false]) {
  const cleanupError = new Error("cleanup");
  let cleanupDone = false;
  const s = new Writable({
    emitClose: false,
    write(_chunk, _encoding, cb) {
      if (reentrantEnd) this.end();
      cb();
    },
    destroy(_error, cb) { setImmediate(() => { cleanupDone = true; cb(cleanupError); }); },
  });
  s.on("error", () => {});
  s.write("x", () => {});
  s.destroy();
  const results = [];
  finished(s, { writable: true, readable: false }, error => results.push([error, cleanupDone]));
  finishedPromise(s, { writable: true, readable: false }).then(
    () => results.push([null, cleanupDone]), error => results.push([error, cleanupDone]));
  await turn();
  await turn();
  await turn();
  await turn();
  assert.equal(results.length, 2, String(reentrantEnd));
  assert.equal(results[0][0], cleanupError, String(reentrantEnd));
  assert.equal(results[1][0], cleanupError, String(reentrantEnd));
  assert.ok(results[0][1] && results[1][1], String(reentrantEnd));
}

// Callbacks owed by the outer frame count as outstanding work too:
// with no end() queued nothing parks, but a writable-only finished()
// registered inside the nested hook (after destroy(), before the
// outer callback runs) still waits for the async cleanup error.
{
  const cleanupError = new Error("cleanup");
  let cleanupDone = false;
  let releaseFirst;
  const results = [];
  const s = new Writable({
    emitClose: false,
    write(chunk, _encoding, cb) {
      if (chunk.toString() === "1") releaseFirst = cb;
      else {
        cb();
        this.destroy();
        finished(s, { writable: true, readable: false }, error => results.push([error, cleanupDone]));
        finishedPromise(s, { writable: true, readable: false }).then(
          () => results.push([null, cleanupDone]), error => results.push([error, cleanupDone]));
      }
    },
    destroy(_error, cb) { setImmediate(() => { cleanupDone = true; cb(cleanupError); }); },
  });
  s.on("error", () => {});
  s.write("1", () => {});
  s.write("2");
  releaseFirst();
  await turn();
  await turn();
  await turn();
  await turn();
  assert.equal(results.length, 2);
  assert.equal(results[0][0], cleanupError);
  assert.equal(results[1][0], cleanupError);
  assert.ok(results[0][1] && results[1][1]);
}

// Callbacks parked by finishAfterOuter count as outstanding work:
// observers registered inside the outer write callback wait for the
// async cleanup error instead of settling on the canceled finish.
for (const destroyInOuter of [true, false]) {
  const cleanupError = new Error("cleanup");
  let cleanupDone = false;
  let releaseFirst;
  const s = new Writable({
    emitClose: false,
    write(chunk, _encoding, cb) {
      if (chunk.toString() === "1") releaseFirst = cb;
      else cb();
    },
    destroy(_error, cb) { setImmediate(() => { cleanupDone = true; cb(destroyInOuter ? cleanupError : null); }); },
  });
  s.on("error", () => {});
  const results = [];
  s.write("1", () => {
    if (destroyInOuter) s.destroy();
    finished(s, { writable: true, readable: false }, error => results.push([error, cleanupDone]));
    finishedPromise(s, { writable: true, readable: false }).then(
      () => results.push([null, cleanupDone]), error => results.push([error, cleanupDone]));
  });
  s.write("2", () => {});
  s.end();
  releaseFirst();
  await turn();
  await turn();
  await turn();
  await turn();
  assert.equal(results.length, 2, String(destroyInOuter));
  if (destroyInOuter) {
    assert.equal(results[0][0], cleanupError);
    assert.equal(results[1][0], cleanupError);
    assert.ok(results[0][1] && results[1][1]);
  } else {
    assert.equal(results[0][0] ?? null, null);
    assert.equal(results[1][0], null);
  }
}

// An async finalizer completing from a macrotask joins the tick queue
// behind ticks already queued, so their destroy(error) is not preempted
// by clean auto-destruction.
for (const fromImmediate of [false, true]) {
  const failure = new Error("failure");
  const events = [];
  const s = new Writable({
    final(cb) {
      events.push("final");
      if (fromImmediate) {
        setImmediate(() => {
          process.nextTick(() => { events.push("tick-destroy"); s.destroy(failure); });
          cb();
        });
      } else {
        process.nextTick(cb);
        process.nextTick(() => { events.push("tick-destroy"); s.destroy(failure); });
      }
    },
  });
  s.on("finish", () => events.push("finish"));
  s.on("error", error => events.push(error));
  let finishedResult = "pending";
  finished(s, error => { finishedResult = error ?? null; });
  s.end();
  await turn();
  await turn();
  await turn();
  assert.equal(s.errored, failure);
  assert.ok(events.includes(failure));
  assert.ok(events.indexOf("tick-destroy") < events.indexOf("finish"));
  assert.ok(events.includes("finish"));
}

// The no-_final fallback completing from a macrotask joins the tick
// queue behind ticks the hook queued before cb(), like the _final path.
for (const Writer of [Writable, Duplex]) {
  const failure = new Error("failure");
  const events = [];
  const s = new Writer({
    read() {},
    write(_chunk, _encoding, cb) {
      setImmediate(() => {
        process.nextTick(() => { events.push("tick-destroy"); s.destroy(failure); });
        cb();
      });
    },
  });
  s.on("finish", () => events.push("finish"));
  s.on("error", error => events.push(error));
  let finishedResult = "pending";
  finished(s, error => { finishedResult = error ?? null; });
  s.write("x");
  s.end();
  await turn();
  await turn();
  await turn();
  assert.equal(s.errored, failure);
  assert.ok(events.includes(failure));
  assert.ok(events.indexOf("tick-destroy") < events.indexOf(failure));
  assert.ok(!events.includes("finish"));
  assert.equal(finishedResult, failure);
}

// A canceled generic write whose callback is deferred still records
// its failure: destroy() with no error followed by cb(failure) in the
// deferred successor settles every observer with that failure.
for (const withUserCb of [false, true]) {
  const failure = new Error("failure");
  const calls = [];
  const s = new Writable({
    write(chunk, _encoding, cb) {
      if (chunk.toString() === "1") queueMicrotask(cb);
      else { this.destroy(); cb(failure); }
    },
  });
  s.on("error", () => {});
  finished(s, error => calls.push(["cb", error ?? null]));
  finishedPromise(s).then(() => calls.push(["promise", null]), error => calls.push(["promise", error]));
  s.write("1");
  if (withUserCb) s.write("2", error => calls.push(["cb2", error ?? null]));
  else s.write("2");
  s.end(error => calls.push(["end", error ?? null]));
  await turn();
  await turn();
  await turn();
  await turn();
  assert.equal(s.errored, failure, String(withUserCb));
  const byName = Object.fromEntries(calls);
  assert.equal(byName.end, failure, String(withUserCb));
  assert.equal(byName.cb, failure, String(withUserCb));
  assert.equal(byName.promise, failure, String(withUserCb));
  if (withUserCb) assert.equal(byName.cb2, failure, String(withUserCb));
}
{ // destroy() with no error and a successful cb stays a clean close.
  const s = new Writable({
    write(chunk, _encoding, cb) {
      if (chunk.toString() === "1") queueMicrotask(cb);
      else { this.destroy(); cb(); }
    },
  });
  s.on("error", () => {});
  let result = "pending";
  finished(s, error => { result = error ?? null; });
  s.write("1");
  s.write("2");
  s.end();
  await turn();
  await turn();
  await turn();
  assert.equal(s.errored, null);
  assert.equal(result, null);
}

// A finish queued reentrantly from a nested write stays behind the
// still-executing deferred callback too: deferPending is already
// spent and nothing is owed, but the executing callback has not yet
// had its chance to destroy the stream.
for (const [destroyAfter, Stream] of [[true, Writable], [true, Duplex], [false, Writable]]) {
  const failure = new Error("failure");
  const events = [];
  let finalRan = false;
  const s = new Stream({
    read() {},
    write(chunk, _encoding, cb) {
      events.push("hook:" + chunk.toString());
      if (chunk.toString() === "2") this.end(error => results.push(["end", error ?? null]));
      cb();
    },
    final(cb) { finalRan = true; events.push("final"); cb(); },
  });
  s.on("finish", () => events.push("finish"));
  s.on("error", error => events.push(error));
  const results = [];
  const opts = Stream === Duplex ? { writable: true, readable: false } : undefined;
  finished(s, opts, error => results.push(["finished", error ?? null]));
  finishedPromise(s, opts).then(() => results.push(["promise", null]), error => results.push(["promise", error]));
  s.write("1", error => {
    events.push("cb1");
    s.write("2", error2 => results.push(["cb2", error2 ?? null]));
    if (destroyAfter) s.destroy(failure);
    events.push("cb1-after");
  });
  await turn();
  await turn();
  await turn();
  await turn();
  const byName = Object.fromEntries(results);
  if (destroyAfter) {
    assert.equal(finalRan, false, Stream.name);
    assert.ok(!events.includes("finish"), Stream.name);
    assert.equal(byName.cb2 ?? null, null, Stream.name);
    assert.equal(byName.end, failure, Stream.name);
    assert.equal(byName.finished, failure, Stream.name);
    assert.equal(byName.promise, failure, Stream.name);
    assert.equal(s.errored, failure, Stream.name);
  } else {
    assert.equal(finalRan, true, Stream.name);
    assert.ok(events.includes("finish"), Stream.name);
    assert.equal(byName.finished, null, Stream.name);
    assert.equal(byName.promise, null, Stream.name);
    assert.ok(events.indexOf("cb1-after") < events.indexOf("final"), Stream.name);
  }
}

// A checkpoint-deferred final write keeps its queued ticks ahead of
// the no-_final finish: the successor dispatched after a checkpoint
// mismatch (or enqueued synchronously behind an async write) carries
// asyncOrigin into the fallback, which honors it with a tick join.
for (const fromPromise of [true, false]) {
  const failure = new Error("failure");
  const events = [];
  let releaseFirst;
  const s = new Duplex({
    readable: false,
    write(chunk, _encoding, cb) {
      if (chunk.toString() === "1") releaseFirst = cb;
      else {
        cb();
        process.nextTick(() => { events.push("tick-destroy"); s.destroy(failure); });
      }
    },
  });
  s.on("finish", () => events.push("finish"));
  s.on("error", error => events.push(error));
  const results = [];
  finished(s, error => results.push(["cb", error ?? null]));
  finishedPromise(s).then(() => results.push(["promise", null]), error => results.push(["promise", error]));
  s.write("1");
  const queueSecond = () => {
    s.write("2");
    s.end(error => results.push(["end", error ?? null]));
  };
  if (fromPromise) Promise.resolve().then(queueSecond);
  else queueSecond();
  setImmediate(() => releaseFirst());
  await turn();
  await turn();
  await turn();
  await turn();
  await turn();
  assert.equal(s.errored, failure, String(fromPromise));
  assert.ok(events.indexOf("tick-destroy") < events.indexOf(failure), String(fromPromise));
  assert.ok(!events.includes("finish"), String(fromPromise));
  const byName = Object.fromEntries(results);
  assert.equal(byName.end, failure, String(fromPromise));
  assert.equal(byName.cb, failure, String(fromPromise));
  assert.equal(byName.promise, failure, String(fromPromise));
}

// Whichever side completes last must deliver its event before destruction.
for (const readableFirst of [false, true]) {
  const s = new Duplex({ read() {} });
  const events = [];
  for (const name of ["end", "finish", "close"]) s.on(name, () => events.push([name, s.destroyed]));
  s.resume();
  const end = () => s.push(null);
  const finish = () => s.end();
  (readableFirst ? end : finish)();
  await turn();
  assert.equal(s.destroyed, false);
  (readableFirst ? finish : end)();
  await turn();
  assert.deepEqual(events, [[readableFirst ? "end" : "finish", false],
    [readableFirst ? "finish" : "end", false], ["close", true]]);
  assert.deepEqual(flags(s), closed);
}

for (const options of [{ readable: false }, { writable: false }]) {
  const s = new Duplex(options);
  if (s.writable) s.end();
  else { s.push(null); s.resume(); }
  await turn();
  assert.deepEqual(flags(s), closed);
}

for (const chunk of [undefined, "buffered"]) {
  const s = new PassThrough();
  s.end(chunk);
  await turn();
  assert.deepEqual(flags(s), done);
  assert.equal(s.read()?.toString(), chunk);
  await turn();
  assert.deepEqual(flags(s), closed);
}

// An earlier empty read must not consume a future EOF. A paused reader
// can still consume it explicitly, or from its readable listener.
for (const mode of ["idle", "paused", "readable"]) {
  const s = new PassThrough();
  if (mode === "paused") s.pause();
  if (mode === "readable") s.on("readable", () => s.read());
  else s.read(0);
  s.end();
  await turn();
  if (mode !== "readable") {
    assert.deepEqual(flags(s), done);
    assert.equal(s.read(1), null);
    await turn();
  }
  assert.deepEqual(flags(s), closed);
}

for (const method of ["on", "once"]) {
  const s = new PassThrough();
  s.end();
  await turn();
  s[method]("readable", () => s.read());
  await turn();
  assert.deepEqual(flags(s), closed);
}

for (const size of [1, "1"]) {
  const s = new PassThrough();
  s.end("x");
  await turn();
  assert.equal(s.read(size).toString(), "x");
  await turn();
  assert.equal(s.destroyed, false);
  assert.equal(s.read(1), null);
  await turn();
  assert.deepEqual(flags(s), closed);
}

// A pending destroy hook owns closure, including any error reported to finished().
{
  const events = [];
  let release;
  const s = new Writable({ destroy(error, cb) {
    events.push(["destroy", error, this === s, s.destroyed, s.closed]);
    release = cb;
  } });
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  let result;
  finished(s, error => { result = error; });
  s.on("error", error => events.push(error.message));
  s.end();
  await turn();
  s.destroy();
  assert.deepEqual(events, ["finish", ["destroy", null, true, true, false]]);
  const failure = new Error("cleanup failed");
  release(failure);
  release();
  await turn();
  assert.equal(s.errored, failure);
  assert.equal(s.closed, true);
  assert.deepEqual(events, ["finish", ["destroy", null, true, true, false], "cleanup failed", "close"]);
  assert.equal(result, failure);
}

// Explicit destruction reports a hook failure once, even with close suppressed.
{
  const events = [];
  const reason = new Error("stop");
  const failure = new Error("cleanup");
  class Sink extends Writable {
    _destroy(error, cb) { events.push(error); throw failure; }
  }
  const s = new Sink({ emitClose: false });
  s.on("error", error => events.push(error));
  s.on("close", () => events.push("close"));
  s.destroy(reason);
  s.destroy();
  assert.equal(s.errored, reason);
  assert.equal(s.closed, true);
  await turn();
  assert.deepEqual(events, [reason, failure]);
}

// With no public close, finished() succeeds at finish but keeps observing
// errors until the caller detaches it. No separate error listener is installed.
for (const delayed of [false, true]) {
  const events = [];
  const failure = new Error("cleanup");
  let release;
  const s = new Writable({ emitClose: false, destroy(error, cb) {
    events.push(["destroy", error]);
    if (delayed) release = cb;
    else cb(failure);
  } });
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  const cleanup = finished(s, error => events.push(["finished", error, s.closed]));
  s.end(() => events.push("end"));
  await turn();
  if (delayed) {
    assert.equal(s.closed, false);
    release(failure);
    await turn();
  }
  assert.deepEqual(events, ["end", "finish", ["finished", undefined, false], ["destroy", null]]);
  assert.equal(s.errored, failure);
  assert.equal(s.closed, true);
  assert.equal(s.listenerCount("error"), 1);
  cleanup();
  assert.equal(s.listenerCount("error"), 0);
}

// The promise API can explicitly opt out of retaining listeners.
{
  const s = new Writable({ emitClose: false });
  const completion = finishedPromise(s, { cleanup: true });
  s.end();
  await completion;
  assert.equal(s.listenerCount("error"), 0);
}

// A hook can acknowledge destruction without re-emitting the original error.
// Both finished() and pipeline() must still receive that exact object on close.
for (const mode of ["destroy", "final", "pipeline", "afterFinish", "bare"]) {
  const reason = new Error(mode);
  const events = [];
  const s = new Writable({
    write(chunk, encoding, cb) { cb(); },
    final(cb) { cb(mode === "afterFinish" ? null : reason); },
    destroy(error, cb) { events.push(["destroy", error]); cb(); },
  });
  s.on("close", () => events.push("close"));
  s.on("error", () => events.push("unexpected error"));
  const observe = error => events.push(["result", error === reason ? "original" : error?.code]);
  if (mode === "pipeline") pipeline(Readable.from(["data"]), s, observe);
  else {
    finished(s, observe);
    if (mode === "afterFinish") {
      s.once("finish", () => s.destroy(reason));
      s.end();
    } else if (mode === "final") s.end();
    else s.destroy(mode === "bare" ? undefined : reason);
  }
  await turn();
  assert.deepEqual(events, [
    ["destroy", mode === "bare" ? null : reason], "close",
    ["result", mode === "bare" ? "ERR_STREAM_PREMATURE_CLOSE" : "original"],
  ]);
}

// Late observers must not rely on a future close event. A queued error
// still needs an observer when destruction has already recorded it.
for (const Stream of [Writable, PassThrough]) {
  for (const emitClose of [false, true]) {
    for (const late of [false, true]) {
      for (const mode of ["destroy", "error", "finished"]) {
        const s = new Stream({ emitClose });
        const reason = new Error("destroyed");
        const events = [];
        if (late) s.on("error", error => assert.equal(error, reason));
        if (mode === "finished") {
          if (Stream === PassThrough) s.resume();
          s.end();
          await turn();
        } else {
          s.destroy(mode === "error" ? reason : undefined);
        }
        if (late) await turn();
        assert.equal(s.closed, true);
        const cleanup = finished(s, error => events.push(error));
        finishedPromise(s).then(() => events.push(undefined), error => events.push(error));
        assert.deepEqual(events, []);
        await turn();
        assert.equal(events.length, 2);
        for (const error of events) {
          if (mode === "destroy") assert.equal(error.code, "ERR_STREAM_PREMATURE_CLOSE");
          else if (mode === "error") assert.equal(error, reason);
          else assert.equal(error == null, true);
        }
        cleanup();
      }
    }
  }
}

// Between dispatch and finish there is no active write or _final hook.
// A pending finish still prevents success while cleanup owns the result.
for (const Stream of [Writable, Duplex]) {
  for (const emitClose of [true, false]) {
    for (const delay of [0, 1, 2]) {
      const failure = new Error("cleanup");
      const results = [];
      let release;
      const s = new Stream({ emitClose, destroy(error, cb) { release = cb; } });
      const watch = () => {
        s.destroy();
        const opts = { readable: false };
        finished(s, opts, error => results.push(error));
        finishedPromise(s, opts).then(() => results.push("success"), error => results.push(error));
      };
      s.end();
      if (delay === 2) queueMicrotask(() => queueMicrotask(watch));
      else if (delay === 1) queueMicrotask(watch);
      else watch();
      await turn();
      assert.deepEqual(results, []);
      release(failure);
      await turn();
      assert.deepEqual(results, [failure, failure]);
      assert.equal(s.writableFinished, false);
    }
  }
}

// Selecting the finalizer also fixes its receiver and implementation.
// Replacing the method after end() cannot invalidate a deferred call.
{
  const events = [];
  const s = new Writable({ final(cb) { events.push(this === s); cb(); } });
  s.on("finish", () => events.push("finish"));
  s.end();
  delete s._final;
  await turn();
  assert.deepEqual(events, [true, "finish"]);
}

// A late observer distinguishes an outstanding finalizer from one that
// already called back, even before the queued finish is delivered.
for (const mode of ["sync", "job", "held"]) {
  let finish, close;
  const failure = new Error("cleanup");
  const s = new Writable({
    emitClose: false,
    final(cb) {
      finish = cb;
      if (mode === "sync") cb();
      if (mode === "job") queueMicrotask(cb);
    },
    destroy(error, cb) { close = cb; },
  });
  const results = [];
  s.end();
  queueMicrotask(() => {
    s.destroy();
    const opts = { readable: false };
    finished(s, opts, error => results.push(error ?? "done"));
    finishedPromise(s, opts).then(() => results.push("done"), error => results.push(error));
  });
  await turn();
  assert.equal(typeof finish, "function");
  assert.deepEqual(results, mode === "held" ? [] : ["done", "done"]);
  close(failure);
  if (mode === "held") finish();
  await turn();
  const expected = mode === "held" ? failure : "done";
  assert.deepEqual(results, [expected, expected]);
  assert.equal(s.closed, true);
  assert.equal(s.writableFinished, mode !== "held");
}

// The final callback outlives its queue entry. A late observer must
// still see a destroy error even when no public close will follow.
for (const Stream of [Writable, Duplex]) {
  for (const emitClose of [true, false]) {
    for (const failure of [undefined, new Error("cleanup")]) {
      let finish, close;
      const s = new Stream({
        emitClose,
        final(cb) { finish = cb; },
        destroy(error, cb) { close = cb; },
      });
      const results = [];
      s.end();
      await turn();
      assert.equal(typeof finish, "function");
      s.destroy();
      const opts = { readable: false };
      finished(s, opts, error => results.push(error ?? "done"));
      finishedPromise(s, opts).then(() => results.push("done"), error => results.push(error));
      await turn();
      assert.deepEqual(results, []);
      close(failure);
      finish();
      await turn();
      const expected = failure ?? "done";
      assert.deepEqual(results, failure || emitClose ? [expected, expected] : []);
      assert.equal(s.writableFinished, false);
    }
  }
}

// Throwing before the final callback retires it as a failure. A late
// observer still gets the recorded error if cleanup omits the reason.
for (const emitClose of [true, false]) {
  const failure = new Error("final");
  const s = new Writable({
    emitClose,
    final() { throw failure; },
    destroy(error, cb) { setImmediate(cb); },
  });
  s.end();
  await turn();
  const results = [];
  finished(s, error => results.push(error));
  finishedPromise(s).then(() => results.push("done"), error => results.push(error));
  await turn();
  assert.equal(s.closed, true);
  assert.deepEqual(results, [failure, failure]);
}

// Late readable-only observers can recognize drained EOF. Observing it
// must not consume data or settle an earlier whole-stream observer.
for (const emitClose of [true, false]) {
  for (const mode of ["empty", "buffered", "drained"]) {
    const s = new PassThrough({ emitClose });
    const results = [];
    let whole = false;
    finished(s, () => { whole = true; });
    if (mode === "empty") s.end();
    else s.end("ab");
    await turn();
    if (mode === "drained") assert.equal(s.read(2).toString(), "ab");
    const opts = { writable: false };
    finished(s, opts, error => results.push(error ?? "done"));
    finishedPromise(s, opts).then(() => results.push("done"), error => results.push(error));
    assert.deepEqual(results, []);
    await turn();
    assert.deepEqual(results, mode === "buffered" ? [] : ["done", "done"]);
    assert.equal(whole, false);
    assert.equal(s.destroyed, false);
    if (mode === "buffered") assert.equal(s.read().toString(), "ab");
    else s.read(0);
    await turn();
    assert.equal(whole, true);
    assert.deepEqual(results, ["done", "done"]);
  }
}

// A late observer of one side need not wait for a pending destroy hook.
// Keep the error listener alive if cleanup subsequently fails.
for (const emitClose of [true, false]) {
  for (const mode of ["empty", "flowing", "buffered"]) {
    for (const failure of [undefined, new Error("cleanup")]) {
      let release;
      const s = new PassThrough({ emitClose, destroy(error, cb) { release = cb; } });
      if (mode !== "buffered") s.resume();
      if (mode === "empty") s.end();
      else s.end("x");
      await turn();
      if (mode === "buffered") s.destroy();
      assert.equal(s.destroyed, true);
      assert.equal(s.closed, false);
      const results = [];
      for (const ignored of ["writable", "readable"]) {
        const opts = { [ignored]: false };
        finished(s, opts, error => results.push(error ?? ignored));
        finishedPromise(s, opts).then(() => results.push(ignored), error => results.push(error));
      }
      assert.deepEqual(results, []);
      await turn();
      const expected = ["readable", "readable", "writable", "writable"];
      assert.deepEqual(results.slice().sort(), expected);
      release(failure);
      await turn();
      assert.equal(s.closed, true);
      assert.deepEqual(results.slice().sort(), expected);
    }
  }
}

// An in-flight write still owns its callback during destruction.
{
  let release, complete;
  const s = new Duplex({
    read() {},
    write(chunk, encoding, cb) { complete = cb; },
    destroy(error, cb) { release = cb; },
  });
  s.write("x");
  await turn();
  s.destroy();
  const results = [];
  finished(s, { readable: false }, error => results.push(error?.code));
  await turn();
  assert.deepEqual(results, []);
  release();
  complete();
  await turn();
  assert.deepEqual(results, ["ERR_STREAM_PREMATURE_CLOSE"]);
}
// A canceled undispatched write keeps late writable-only finished
// observers pending until asynchronous cleanup settles.
{
  const failure = new Error("cleanup failed");
  let release;
  const s = new Writable({
    emitClose: false,
    write(_chunk, _encoding, cb) { queueMicrotask(cb); },
    destroy(_error, cb) { release = cb; },
  });
  s.on("error", () => {});
  s.write("x");
  s.destroy();
  const results = [];
  finished(s, { readable: false }, error => results.push(error));
  finishedPromise(s, { readable: false }).then(() => results.push("ok"), error => results.push(error));
  await turn();
  assert.deepEqual(results, []);
  release(failure);
  await turn();
  await turn();
  assert.deepEqual(results, [failure, failure]);
}
// A queued write completing after _destroy has finished cannot
// retroactively turn a premature close into success: endDrained
// freezes at close, so the skipped _final reports premature close.
// Draining while a retained _destroy is still pending still counts.
for (const mode of ["exact", "retained-destroy", "no-second-write"]) {
  const events = [];
  let releaseFirst;
  let releaseDestroy;
  let finalRan = false;
  const s = new Writable({
    write(chunk, _encoding, cb) {
      if (chunk.toString() === "1") releaseFirst = cb;
      else queueMicrotask(cb);
    },
    final(cb) { finalRan = true; cb(); },
    destroy(error, cb) {
      if (mode === "retained-destroy") releaseDestroy = () => cb(null);
      else cb(error);
    },
  });
  s.on("finish", () => events.push("finish"));
  s.on("error", () => {});
  const results = [];
  finished(s, error => results.push(["cb", error ?? null]));
  finishedPromise(s).then(() => results.push(["promise", null]), error => results.push(["promise", error]));
  s.write("1");
  if (mode !== "no-second-write") s.write("2");
  s.end();
  setImmediate(() => { releaseFirst(); s.destroy(); });
  await turn();
  await turn();
  await turn();
  if (mode === "retained-destroy") {
    releaseDestroy();
    await turn();
    await turn();
  }
  const byName = Object.fromEntries(results);
  assert.equal(s.errored, null, mode);
  if (mode === "exact") {
    assert.equal(finalRan, false, mode);
    assert.ok(!events.includes("finish"), mode);
    assert.equal(byName.cb?.code, "ERR_STREAM_PREMATURE_CLOSE", mode);
    assert.equal(byName.promise?.code, "ERR_STREAM_PREMATURE_CLOSE", mode);
  } else if (mode === "retained-destroy") {
    assert.equal(finalRan, false, mode);
    assert.ok(!events.includes("finish"), mode);
    assert.equal(byName.cb, null, mode);
    assert.equal(byName.promise, null, mode);
  } else {
    assert.equal(finalRan, true, mode);
    assert.equal(byName.cb, null, mode);
    assert.equal(byName.promise, null, mode);
  }
}

// A completed inline write whose user callback is still queued also keeps
// late writable-only finished observers pending until cleanup settles.
{
  const failure = new Error("cleanup failed");
  let release;
  const s = new PassThrough({ emitClose: false });
  s._destroy = (_error, cb) => { release = cb; };
  s.on("error", () => {});
  s.write("x", () => {});
  s.destroy();
  const results = [];
  finished(s, { readable: false }, error => results.push(error));
  finishedPromise(s, { readable: false }).then(() => results.push("ok"), error => results.push(error));
  await turn();
  assert.deepEqual(results, []);
  release(failure);
  await turn();
  await turn();
  assert.deepEqual(results, [failure, failure]);
}
// Registering late finished observers from inside a completed write's
// callback settles them: the active entry already has its result, even
// though advance() has not retired it yet. A cleanup error that arrives
// later is emitted on the stream but does not change that settlement.
for (const destroyError of [false, true]) {
  const failure = new Error("cleanup failed");
  const s = new Writable({
    emitClose: false,
    write(_chunk, _encoding, cb) { setImmediate(cb); },
    destroy(_error, cb) { setImmediate(() => cb(destroyError ? failure : undefined)); },
  });
  s.on("error", () => {});
  const results = [];
  s.write("x", () => {
    s.destroy();
    finished(s, { readable: false }, error => results.push(error ?? "done"));
    finishedPromise(s, { readable: false }).then(() => results.push("done"), error => results.push(error));
  });
  await turn();
  await turn();
  await turn();
  assert.deepEqual(results, ["done", "done"]);
  assert.equal(s.destroyed, true);
}
// A write still queued behind the completed active entry keeps late
// observers pending, exactly as in Node.
{
  const s = new Writable({
    emitClose: false,
    write(_chunk, _encoding, cb) { setImmediate(cb); },
    destroy(_error, cb) { setImmediate(() => cb()); },
  });
  s.on("error", () => {});
  const results = [];
  s.write("x");
  s.write("y", () => {
    s.destroy();
    finished(s, { readable: false }, error => results.push(error ?? "done"));
    finishedPromise(s, { readable: false }).then(() => results.push("done"), error => results.push(error));
  });
  s.write("z");
  await turn();
  await turn();
  await turn();
  assert.deepEqual(results, []);
}

// Without a _final hook, automatic destruction starts before jobs queued
// by finish listeners, so their later destroy(error) cannot replace success.
for (const api of ["callback", "promise"]) {
  const failure = new Error("failure");
  const s = new Writable({ write(_chunk, _encoding, cb) { cb(); } });
  s.on("error", () => {});
  let destroyedAtJob = null;
  s.on("finish", () => queueMicrotask(() => {
    destroyedAtJob = s.destroyed;
    s.destroy(failure);
  }));
  const results = [];
  const complete = error => results.push(error ?? "done");
  if (api === "callback") finished(s, complete);
  else finishedPromise(s).then(() => complete(null), complete);
  s.write("x");
  s.end();
  await turn();
  await turn();
  assert.deepEqual(results, ["done"]);
  assert.equal(destroyedAtJob, true);
  assert.equal(s.errored, null);
}

// With a real _final hook, deferred auto-destruction is queued ahead of
// jobs submitted by finish listeners, while jobs the hook itself queued
// before finishing still win.
for (const api of ["callback", "promise"]) {
  const failure = new Error("failure");
  const s = new Writable({
    write(_chunk, _encoding, cb) { queueMicrotask(cb); },
    final(cb) { cb(); },
  });
  s.on("error", () => {});
  let destroyedAtJob = null;
  s.on("finish", () => queueMicrotask(() => {
    destroyedAtJob = s.destroyed;
    s.destroy(failure);
  }));
  const results = [];
  const complete = error => results.push(error ?? "done");
  if (api === "callback") finished(s, complete);
  else finishedPromise(s).then(() => complete(null), complete);
  s.write("x");
  s.end();
  await turn();
  await turn();
  assert.deepEqual(results, ["done"]);
  assert.equal(destroyedAtJob, true);
  assert.equal(s.errored, null);
}
{
  const failure = new Error("failure");
  const events = [];
  const s = new Writable({
    write(_chunk, _encoding, cb) { cb(); },
    final(cb) { queueMicrotask(() => s.destroy(failure)); cb(); },
  });
  s.on("error", error => events.push(error));
  finishedPromise(s).then(() => events.push("done"), error => events.push(error));
  s.write("x");
  s.end();
  await turn();
  await turn();
  assert.equal(s.errored, failure);
  assert.ok(events.includes(failure));
}

// Deferred auto-destruction is also queued ahead of jobs submitted by
// end callbacks: a destroy(error) microtask queued inside the end
// callback cannot replace the successful finish for finished() observers.
for (const api of ["callback", "promise"]) {
  const failure = new Error("failure");
  const events = [];
  const s = new PassThrough({ readable: false });
  s.on("error", error => events.push(error));
  s.on("finish", () => events.push("finish"));
  const results = [];
  const complete = error => results.push(error ?? "done");
  const opts = { writable: true, readable: false };
  if (api === "callback") finished(s, opts, complete);
  else finishedPromise(s, opts).then(() => complete(null), complete);
  s.end(() => queueMicrotask(() => s.destroy(failure)));
  await turn();
  await turn();
  await turn();
  assert.deepEqual(results, ["done"], api);
  assert.ok(events.includes("finish"), api);
  assert.equal(s.errored, null, api);
  assert.equal(s.closed, true, api);
}
{ // A synchronous destroy inside the end callback still surfaces after finish.
  const failure = new Error("failure");
  const events = [];
  const s = new PassThrough({ readable: false });
  s.on("error", error => events.push(error));
  s.on("finish", () => events.push("finish"));
  const results = [];
  const opts = { writable: true, readable: false };
  finished(s, opts, error => results.push(error ?? "done"));
  finishedPromise(s, opts).then(() => results.push("done"), error => results.push(error));
  s.end(() => s.destroy(failure));
  await turn();
  await turn();
  await turn();
  assert.deepEqual(results, ["done", "done"]);
  assert.ok(events.indexOf("finish") < events.indexOf(failure));
  assert.equal(s.errored, failure);
}

// Without a _final hook, finish commits at a checkpoint after jobs the
// asynchronous write hook queued during completion, so its destroy wins.
{
  const failure = new Error("failure");
  const events = [];
  const s = new Writable({
    write(_chunk, _encoding, cb) {
      events.push("hook");
      queueMicrotask(() => { cb(); queueMicrotask(() => s.destroy(failure)); });
    },
  });
  s.on("finish", () => events.push("finish"));
  s.on("error", error => events.push(error));
  let endResult = "pending";
  let finishedResult = "pending";
  finished(s, error => { finishedResult = error ?? null; });
  s.end("x", error => { endResult = error ?? null; });
  await turn();
  await turn();
  assert.equal(endResult, failure);
  assert.equal(finishedResult, failure);
  assert.ok(events.includes(failure));
  assert.ok(!events.includes("finish"));
  assert.equal(s.writableFinished, false);
}

// At close an empty EOF is complete even without a delivered end event.
// Buffered data still needs a consumer. Check observers on both sides of close.
for (const buffered of [false, true]) {
  for (const timing of ["before", "same", "late"]) {
    const s = new PassThrough();
    const results = [];
    function watch() {
      finished(s, error => results.push(error?.code ?? "done"));
      finishedPromise(s).then(() => results.push("done"), error => results.push(error.code));
    }
    if (timing === "before") watch();
    if (buffered) s.end("data");
    else s.end();
    await turn();
    assert.equal(s.writableFinished, true);
    assert.deepEqual(results, []);
    s.destroy();
    if (timing === "late") await turn();
    if (timing !== "before") watch();
    await turn();
    const expected = buffered ? "ERR_STREAM_PREMATURE_CLOSE" : "done";
    assert.deepEqual(results, [expected, expected]);
  }
}

// Live watchers see the emitted replacement. After close the recorded
// destroy reason remains available to newly attached observers.
{
  const reason = new Error("original");
  const replacement = new Error("cleanup");
  const s = new Writable({ destroy(error, cb) { cb(replacement); } });
  const results = [];
  const watch = () => {
    finished(s, error => results.push(error));
    finishedPromise(s).catch(error => results.push(error));
  };
  watch();
  s.destroy(reason);
  await turn();
  watch();
  await turn();
  assert.equal(results.length, 4);
  assert.equal(results[0], replacement);
  assert.equal(results[1], replacement);
  assert.equal(results[2], reason);
  assert.equal(results[3], reason);
}

// Node 24.22.3 and 26.15.1 use the recorded reason once closed, even
// before the queued cleanup error is emitted. Node 24.15.0 differed.
for (const emitClose of [false, true]) {
  const reason = new Error("original");
  const cleanup = new Error("cleanup");
  const s = new Writable({ emitClose, destroy(error, cb) { cb(cleanup); } });
  const results = [];
  s.destroy(reason);
  finished(s, error => results.push(error));
  finishedPromise(s).catch(error => results.push(error));
  await turn();
  assert.deepEqual(results, [reason, reason]);
}

// Even an error settlement must leave an observer for a second failure
// during teardown. Neither observer may settle twice.
for (const stage of ["write", "flush"]) {
  for (const emitClose of [true, false]) {
    const failure = new Error(stage);
    const cleanupError = new Error("cleanup");
    const events = [];
    const destroy = (error, cb) => { events.push("destroy"); cb(cleanupError); };
    const s = stage === "write"
      ? new Writable({ emitClose, destroy, write(x, enc, cb) { cb(failure); } })
      : new Transform({ emitClose, destroy, flush(cb) { cb(failure); } });
    const results = [];
    const detach = finished(s, error => results.push(error));
    finishedPromise(s).then(() => results.push("success"), error => results.push(error));
    s.on("close", () => events.push("close"));
    if (stage === "write") s.end("x");
    else s.end();
    await turn();
    assert.deepEqual(events, emitClose ? ["destroy", "close"] : ["destroy"]);
    assert.equal(results.length, 2);
    assert.equal(results[0], results[1]);
    assert.equal(results[0], cleanupError);
    assert.equal(s.errored, failure);
    assert.equal(s.listenerCount("error"), 2);
    detach();
    assert.equal(s.listenerCount("error"), 1);
  }
}

// A failed write owns the queue. No later entry can run a successful
// finalizer, and the destroy hook sees the original failure exactly once.
for (const mode of ["write", "writev", "transform"]) {
  for (const async of [false, true]) {
    for (const autoDestroy of [false, true]) {
      const failure = new Error("write");
      const events = [];
      const fail = cb => {
        events.push("attempt");
        if (async) setImmediate(cb, failure);
        else cb(failure);
      };
      const options = {
        autoDestroy,
        final(cb) { events.push("final"); cb(); },
        destroy(error, cb) { assert.equal(error, failure); events.push("destroy"); cb(error); },
      };
      if (mode === "transform") options.transform = (x, enc, cb) => fail(cb);
      else if (mode === "writev") options.writev = (xs, cb) => fail(cb);
      else options.write = (x, enc, cb) => fail(cb);
      const s = mode === "transform" ? new Transform(options) : new Writable(options);
      const record = name => error => { assert.equal(error, failure); events.push(name); };
      s.on("error", record("error"));
      s.on("finish", () => events.push("finish"));
      s.on("close", () => events.push("close"));
      finished(s, record("finished"));
      finishedPromise(s).then(() => events.push("success"), record("promise"));
      if (mode === "writev") s.cork();
      s.write("a", record("a"));
      s.write("b", record("b"));
      s.end("c", record("end"));
      s.end(record("end2"));
      await turn();
      await turn();
      const ends = ["end", "end2"];
      const errors = ["error", "finished"];
      const cleanup = autoDestroy ? ["destroy"] : errors;
      assert.deepEqual(events, ["attempt", "a", "b",
        ...(async ? [...ends, ...cleanup] : [...cleanup, ...ends]),
        ...(autoDestroy ? [...errors, "close"] : []), "promise"]);
      assert.equal(s.writableLength, 0);
      assert.deepEqual(flags(s), [false, async, false, autoDestroy, autoDestroy, failure]);
    }
  }
}

// A synchronous failure behind a held write is still after end().
// Late write-after-end callbacks must not replace the recorded error.
{
  const failure = new Error("queued");
  const events = [];
  const s = new Writable({
    autoDestroy: false,
    write(chunk, enc, cb) {
      if (String(chunk) === "held") setImmediate(cb);
      else cb(failure);
    },
  });
  s.on("error", error => events.push(error));
  s.write("held");
  s.end("fail", error => events.push(error));
  await turn();
  await turn();
  assert.equal(s.writableEnded, true);
  assert.deepEqual(events, [failure, failure]);
  s.write("late", error => events.push(error.code));
  s.end("late", error => events.push(error.code));
  await turn();
  assert.deepEqual(events, [failure, failure, "ERR_STREAM_WRITE_AFTER_END", "ERR_STREAM_WRITE_AFTER_END"]);
  assert.equal(s.errored, failure);
}

// Reentrant destruction owns the emitted error, but not the failed
// operation or its pending end callbacks.
for (const replacement of [undefined, new Error("replacement")]) {
  const failure = new Error("write");
  const events = [];
  const s = new Writable({ autoDestroy: false, write(x, enc, cb) { cb(failure); } });
  s.on("error", error => events.push(error));
  s.on("close", () => events.push("close"));
  s.write("x", error => { events.push(error); s.destroy(replacement); });
  s.end(error => events.push(error));
  await turn();
  assert.deepEqual(events, [failure, failure, ...(replacement ? [replacement] : []), "close"]);
  assert.equal(s.errored, failure);
}

// EOF can precede both asynchronous finalization and cancellation.
// Watching only the writable side must still observe cleanup failure.
for (const emitClose of [false, true]) {
  const failure = new Error("cleanup");
  let finish, close;
  const s = new Duplex({
    emitClose,
    read() {},
    write(x, enc, cb) { this.push(null); cb(); },
    final(cb) { finish = cb; },
    destroy(error, cb) { close = cb; },
  });
  const results = [];
  const opts = { readable: false };
  s.end("x");
  s.destroy();
  finished(s, opts, error => results.push(error));
  finishedPromise(s, opts).then(() => results.push("success"), error => results.push(error));
  await turn();
  assert.equal(typeof finish, "function");
  assert.deepEqual(results, []);
  close(failure);
  finish();
  await turn();
  assert.deepEqual(results, [failure, failure]);
  assert.equal(s.writableFinished, false);
}


// A failed _final is a terminal result for repeated end() calls:
// with autoDestroy off, later end callbacks settle with that failure
// instead of being appended to a queue nothing drains.
for (const mode of ["same-turn", "later-turn", "async-final"]) {
  const failure = new Error("failure");
  const s = new Writable({
    autoDestroy: false,
    final(cb) {
      if (mode === "async-final") setImmediate(() => cb(failure));
      else cb(failure);
    },
  });
  s.on("error", () => {});
  const results = [];
  s.end(error => results.push(["first", error ?? null]));
  s.end(error => results.push(["second", error ?? null]));
  if (mode === "later-turn") {
    await turn();
    await turn();
    s.end(error => results.push(["third", error ?? null]));
  }
  await turn();
  await turn();
  await turn();
  const byName = Object.fromEntries(results);
  assert.equal(byName.first, failure, mode);
  assert.equal(byName.second, failure, mode);
  if (mode === "later-turn") assert.equal(byName.third, failure, mode);
}
{ // Successful final: repeated ends settle null as before.
  const s = new Writable({ autoDestroy: false, final(cb) { cb(); } });
  const results = [];
  s.end(error => results.push(error ?? null));
  s.end(error => results.push(error ?? null));
  await turn();
  await turn();
  assert.deepEqual(results, [null, null]);
}

globalThis.passed = true;
