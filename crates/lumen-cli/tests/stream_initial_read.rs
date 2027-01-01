use std::{fs, process::Command};

#[test]
fn initial_read_respects_microtask_checkpoints() {
    let path = std::env::temp_dir().join(format!("lumen-initial-read-{}.cjs", std::process::id()));
    let source = r#"
const assert = require("node:assert/strict");
const { Duplex, PassThrough, Transform, Writable, finished, promises } = require("node:stream");
for (const mode of ["before", "after", "promise", "syncFilter", "asyncFilter"]) {
  const filter = mode.endsWith("Filter");
  const s = filter ? new Transform({
    transform(chunk, encoding, cb) {
      if (mode === "asyncFilter") queueMicrotask(cb);
      else cb();
    },
  }) : new PassThrough();
  if (mode === "before") s.end();
  s.on("readable", () => {});
  if (mode === "promise") Promise.resolve().then(() => s.end());
  if (mode === "after") s.end();
  if (filter) s.end("abc");
  setImmediate(() => {
    assert.equal(s.closed, mode !== "promise" && mode !== "asyncFilter", mode);
    if (!s.closed) s.read();
  });
}
// A filtering transform submits its job before a later subscription.
// A separate flush tick, however, can be behind the initial read.
for (const mixed of [true, false]) {
  const events = [];
  const s = new Transform({
    transform(x, enc, cb) {
      if (mixed) queueMicrotask(() => process.nextTick(cb));
      else process.nextTick(cb);
    },
    flush(cb) { if (mixed) cb(); else process.nextTick(cb); },
  });
  finished(s, error => events.push(error ?? "callback"));
  promises.finished(s).then(() => events.push("promise"));
  s.end("x");
  const listen = () => s.on("readable", () => {});
  if (mixed) queueMicrotask(listen);
  else listen();
  setImmediate(() => {
    assert.equal(s.closed, mixed);
    assert.deepEqual(events, mixed ? ["callback", "promise"] : []);
    if (!mixed) s.read();
  });
}
// A later cleanup error cannot retract an accepted end cancellation.
{
  const events = [];
  const s = new Transform({
    transform(x, enc, cb) { this.destroy(); cb(); },
    destroy(error, cb) { queueMicrotask(() => cb(new Error("cleanup"))); },
  });
  s.on("error", error => events.push(error.message));
  s.on("close", () => events.push("close"));
  s.write("x", () => events.push("write"));
  s.end(error => events.push(error?.code));
  setImmediate(() => {
    assert.deepEqual(events, ["write", "ERR_STREAM_DESTROYED", "cleanup", "close"]);
  });
}

// Uncorking must submit the batch before the listener's microtask.
// A synchronous completion still defers the individual write callbacks.
for (const mode of ["sync", "mixed", "error"]) {
  const results = [];
  const failure = new Error("writev");
  const s = new Duplex({
    read() {},
    writev(entries, cb) {
      assert.deepEqual(entries.map(e => String(e.chunk)), ["a", "bb"]);
      if (mode === "error") return cb(failure);
      const complete = () => { this.push(null); cb(); };
      if (mode === "mixed") queueMicrotask(() => process.nextTick(complete));
      else complete();
    },
  });
  const expected = mode === "error" ? failure : "ok";
  finished(s, error => results.push(error ?? "ok"));
  promises.finished(s).then(() => results.push("ok"), error => results.push(error));
  s.cork();
  s.write("a", error => results.push(error ?? "ok"));
  s.write("bb", error => results.push(error ?? "ok"));
  s.end();
  assert.deepEqual(results, []);
  queueMicrotask(() => s.on("readable", () => {}));
  setImmediate(() => {
    assert.deepEqual(results, [expected, expected, expected, expected]);
    assert.equal(s.writableLength, 0);
    assert.equal(s.closed, true);
  });
}

// A plain Duplex can submit the EOF job from either hook.
for (const hook of ["write", "final"]) {
  function complete(cb) {
    queueMicrotask(() => process.nextTick(() => { this.push(null); cb(); }));
  }
  const options = { read() {} };
  if (hook === "write") options.write = function (x, enc, cb) { complete.call(this, cb); };
  else options.final = complete;
  const s = new Duplex(options);
  const events = [];
  finished(s, error => events.push(error ?? "callback"));
  promises.finished(s).then(() => events.push("promise"));
  s.end(hook === "write" ? "x" : undefined);
  queueMicrotask(() => s.on("readable", () => {}));
  setImmediate(() => {
    assert.deepEqual(events, ["callback", "promise"]);
    assert.equal(s.closed, true);
  });
}
// A write already in _transform can finish in the same callback that
// adds the listener. A release in a later microtask misses that read.
for (const timing of ["sync", "promise", "later"]) {
  let release;
  const s = new Transform({ transform(chunk, encoding, cb) { release = cb; } });
  const events = [];
  finished(s, error => events.push(error ?? "done"));
  promises.finished(s).then(() => events.push("promise"));
  s.end("x");
  setImmediate(() => {
    s.on("readable", () => events.push("readable"));
    if (timing === "sync") release();
    else if (timing === "promise") Promise.resolve().then(release);
    else setImmediate(release);
    setImmediate(() => {
      if (timing !== "sync") {
        assert.deepEqual(events, ["readable"]);
        assert.equal(s.closed, false);
        s.read();
      }
      setImmediate(() => {
        assert.deepEqual(events, ["readable", "done", "promise"]);
        assert.equal(s.closed, true);
      });
    });
  });
}
for (const earlier of [true, false]) {
  const s = new Transform({ flush(cb) { process.nextTick(cb); } });
  if (earlier) s.end();
  s.on("readable", () => {});
  if (!earlier) s.end();
  setImmediate(() => {
    assert.equal(s.closed, earlier);
    if (!s.closed) s.read();
  });
}
// Only writes already submitted can enqueue a completion ahead of the
// initial read. A second asynchronous write falls beyond that boundary.
for (const order of ["before", "between", "after", "twice", "earlyTick", "lateTick"]) {
  const s = new Transform({ transform(x, enc, cb) { process.nextTick(cb); } });
  if (order !== "before" && order !== "after") s.write("x");
  if (order === "after" || order === "twice") s.end("y");
  if (order === "earlyTick") process.nextTick(() => s.end());
  s.on("readable", () => {});
  if (order === "before") s.end("x");
  if (order === "between") s.end();
  if (order === "lateTick") process.nextTick(() => s.end());
  const events = [];
  finished(s, error => events.push(error ?? "done"));
  promises.finished(s).then(() => events.push("promise"));
  setImmediate(() => {
    const complete = ["after", "between", "earlyTick"].includes(order);
    assert.equal(s.closed, complete);
    assert.deepEqual(events, complete ? ["done", "promise"] : []);
    if (!complete) s.read();
  });
}
// The initial read has a position in the tick queue. Promises precede
// that queue only when the listener itself is added during a checkpoint.
function checkOrder(inPromise) {
  for (const tick of [false, true]) {
    for (const earlier of [false, true]) {
      for (const Stream of [PassThrough, Duplex]) {
        const s = new Stream({ read() {} });
        if (Stream === Duplex) s.end();
        const end = () => Stream === Duplex ? s.push(null) : s.end();
        const post = () => tick ? process.nextTick(end) : Promise.resolve().then(end);
        if (earlier) post();
        s.on("readable", () => {});
        if (!earlier) post();
        const events = [];
        finished(s, error => events.push(error ?? "done"));
        promises.finished(s).then(() => events.push("promise"));
        setImmediate(() => {
          const complete = tick ? earlier : inPromise;
          assert.equal(s.closed, complete);
          assert.deepEqual(events, complete ? ["done", "promise"] : []);
          if (!complete) s.read();
        });
      }
    }
  }
}
// A finish listener can synchronously supply EOF if end() queued
// finish before the initial read. Promises created in finish run later.
function checkFinish() {
  for (const earlier of [false, true]) {
    for (const deferred of [false, true]) {
      const s = new Duplex({ read() {} });
      s.on("finish", () => {
        if (deferred) Promise.resolve().then(() => s.push(null));
        else s.push(null);
      });
      if (earlier) s.end();
      s.on("readable", () => {});
      if (!earlier) s.end();
      setImmediate(() => {
        assert.equal(s.closed, earlier && !deferred);
        if (!s.closed) s.read();
      });
    }
  }
}
// A finish submitted before a CommonJS checkpoint can complete before
// a nested destroy job. Inside the checkpoint the destroy wins.
for (const inJob of [false, true]) {
  const events = [];
  const s = new Writable();
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  const run = () => {
    s.end();
    queueMicrotask(() => queueMicrotask(() => {
      assert.equal(s.writableFinished, !inJob);
      s.destroy();
    }));
  };
  if (inJob) queueMicrotask(run);
  else run();
  setImmediate(() => assert.deepEqual(events, inJob ? ["close"] : ["finish", "close"]));
}
// A plain finalizer reserves the finish position when it calls back.
// A later destroy job cannot overtake that completion in CommonJS.
{
  const events = [];
  const s = new Writable({ final(cb) { cb(); queueMicrotask(() => this.destroy(new Error("late"))); } });
  s.on("finish", () => events.push("finish"));
  s.on("close", () => events.push("close"));
  s.on("error", error => events.push(error));
  s.end();
  setImmediate(() => assert.deepEqual(events, ["finish", "close"]));
}
// A CommonJS tick chain can submit end() before the subscribing job.
// A chain started by a job does not have that priority.
for (const inJob of [false, true]) {
  for (const nested of [false, true]) {
    const events = [];
    const s = new Transform({
      flush(cb) { process.nextTick(cb); },
    });
    finished(s, error => events.push(error ?? "callback"));
    promises.finished(s).then(() => events.push("promise"));
    const run = () => {
      const end = () => s.end();
      process.nextTick(nested ? () => process.nextTick(end) : end);
      queueMicrotask(() => s.on("readable", () => {}));
    };
    if (inJob) queueMicrotask(run);
    else run();
    setImmediate(() => {
      assert.equal(s.closed, !inJob);
      assert.deepEqual(events, inJob ? [] : ["callback", "promise"]);
      if (inJob) s.read();
    });
  }
}
// Outside a checkpoint, Node drains ticks from end() before a microtask
// can subscribe. Ticks first submitted by a promise have no such priority.
for (const stage of ["write", "flush", "split", "duplexFinal", "duplexWrite"]) {
  for (const depth of [1, 2, 3]) {
    for (const timing of ["sync", "earlyTick", "tick", "twoTicks", "job", "twoJobs", "unrelated"]) {
      const complete = cb => {
        function next(n) {
          if (n) process.nextTick(() => next(n - 1));
          else cb();
        }
        if (timing === "unrelated") {
          // A no-op tick must not bring a promise's nested ticks forward.
          process.nextTick(() => {});
          queueMicrotask(() => next(depth + 1));
        } else next(depth);
      };
      const s = stage.startsWith("duplex") ? new Duplex({
        read() {},
        write(x, enc, cb) { complete(cb); },
        final(cb) {
          const end = () => { this.push(null); cb(); };
          if (stage === "duplexFinal") complete(end);
          else end();
        },
      }) : new Transform({
        transform(x, enc, cb) { complete(cb); },
        flush(cb) { if (stage === "flush") complete(cb); else cb(); },
      });
      const events = [];
      finished(s, error => events.push(error ?? "done"));
      promises.finished(s).then(() => events.push("promise"));
      const listen = () => {
        s.on("readable", () => {});
        if (stage === "split") s.end();
      };
      // A subscription queued before the operation must keep its
      // original place even though both callbacks run after end().
      if (timing === "earlyTick") process.nextTick(listen);
      if (stage === "split") s.write("x");
      else if (stage === "write" || stage === "duplexWrite") s.end("x");
      else s.end();
      if (timing === "sync") listen();
      else if (timing === "tick") process.nextTick(listen);
      else if (timing === "twoTicks") process.nextTick(() => process.nextTick(listen));
      else if (timing === "twoJobs") Promise.resolve().then(() => queueMicrotask(listen));
      else if (timing !== "earlyTick") queueMicrotask(listen);
      setImmediate(() => {
        const limits = { sync: 1, earlyTick: 1, tick: 2, twoTicks: 3, job: 3, twoJobs: 3, unrelated: 0 };
        const closed = depth <= limits[timing];
        assert.equal(s.closed, closed, [stage, depth, timing].join("/"));
        assert.deepEqual(events, closed ? ["done", "promise"] : []);
        if (!closed) s.read();
      });
    }
  }
}
// A dispatched write can still have earlier submissions queued behind it.
// Only the job after a CommonJS submission follows their entire tick chain.
for (const count of [2, 4]) {
  for (const delay of ["sync", "job", "held"]) {
    for (const flush of [false, true]) {
      let writes = 0;
      const s = new Transform({
        transform(x, enc, cb) {
          if (++writes === count && delay === "held") setImmediate(cb);
          else process.nextTick(cb);
        },
        flush(cb) { if (flush) process.nextTick(cb); else cb(); },
      });
      const events = [];
      finished(s, error => events.push(error ?? "done"));
      promises.finished(s).then(() => events.push("promise"));
      for (let i = 1; i < count; i++) s.write("x");
      s.end("y");
      const listen = () => s.on("readable", () => {});
      if (delay === "sync") listen();
      else queueMicrotask(listen);
      setImmediate(() => setImmediate(() => {
        assert.equal(writes, count);
        assert.equal(s.closed, delay === "job");
        assert.deepEqual(events, s.closed ? ["done", "promise"] : []);
        if (!s.closed) s.read();
      }));
    }
  }
}
checkFinish();
process.nextTick(checkFinish);
Promise.resolve().then(checkFinish);
checkOrder(false);
Promise.resolve().then(() => checkOrder(true));
process.nextTick(() => checkOrder(false));
setImmediate(() => checkOrder(false));
// Idle flush work is submitted inside end(), ahead of later subscriptions.
// An extra asynchronous hop puts EOF beyond the listener's initial read.
for (const mode of ["tick", "microtask", "promise"]) {
  for (const extra of [false, true]) {
    const schedule = mode === "tick" ? process.nextTick :
      mode === "promise" ? fn => Promise.resolve().then(fn) : queueMicrotask;
    const run = () => {
      const events = [];
      const s = new Transform({
        flush(cb) {
          events.push("flush");
          schedule(() => process.nextTick(() => extra ? process.nextTick(cb) : cb()));
        },
      });
      finished(s, error => events.push(error ?? "done"));
      promises.finished(s).then(() => events.push("promise"));
      s.end();
      assert.deepEqual(events, ["flush"]);
      schedule(() => s.on("readable", () => {}));
      setImmediate(() => {
        assert.equal(s.closed, !extra, mode);
        assert.deepEqual(events, extra ? ["flush"] : ["flush", "done", "promise"]);
        if (extra) s.read();
      });
    };
    if (mode === "tick") process.nextTick(run);
    else run();
  }
}
// A flush tick that enqueues a microtask callback ahead of the
// initial-read check must still deliver EOF to that read.
{
  const events = [];
  const s = new Transform({
    flush(cb) { process.nextTick(() => queueMicrotask(cb)); },
  });
  finished(s, error => events.push(error ?? "done"));
  promises.finished(s).then(() => events.push("promise"));
  s.end();
  queueMicrotask(() => s.on("readable", () => {}));
  setImmediate(() => {
    assert.equal(s.closed, true);
    assert.deepEqual(events, ["done", "promise"]);
  });
}
// A successful flush queues finish even if the hook then tears down.
for (const failure of [undefined, new Error("after flush")]) {
  const events = [];
  const s = new Transform({
    flush(cb) {
      cb();
      if (failure) throw failure;
      this.destroy();
    },
  });
  s.on("finish", () => events.push("finish"));
  s.on("error", error => events.push(error));
  s.on("close", () => events.push("close"));
  s.end();
  assert.deepEqual(events, []);
  setImmediate(() => assert.deepEqual(events,
    failure ? ["finish", failure, "close"] : ["finish", "close"]));
}
"#;
    let eval = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args(["-e", source])
        .output()
        .unwrap();
    assert!(eval.status.success() && eval.stderr.is_empty(), "{eval:?}");
    fs::write(&path, source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .arg(&path)
        .output()
        .unwrap();
    fs::remove_file(path).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
}
