const assert = require("node:assert/strict");
const { createHook, AsyncResource } = require("node:async_hooks");

const results = {};

// Missing callbacks stay absent even if a prototype changes after registration.
{
  const hook = createHook({});
  let calls = 0;
  Object.prototype.before = () => calls++;
  try {
    hook.enable();
    new AsyncResource("prototype").runInAsyncScope(() => {});
  } finally {
    hook.disable();
    delete Object.prototype.before;
  }
  assert.equal(calls, 0);
  results.prototypeCalls = calls;
}

function record(name, seen) {
  results[name] = seen.slice();
}

// Reviewer case: nested init keeps the outer snapshot; later sees the mutation.
{
  const seen = [];
  const b = createHook({ init(id, type) { seen.push("b:" + type); } });
  const a = createHook({
    init(id, type) {
      seen.push("a:" + type);
      if (type === "outer") {
        a.disable();
        b.enable();
        new AsyncResource("inner");
      }
    },
  });
  a.enable();
  new AsyncResource("outer");
  new AsyncResource("later");
  b.disable();
  assert.deepEqual(seen, ["a:outer", "a:inner", "b:later"]);
  record("reviewer", seen);
}

// Enabling a hook during init does not add it to the current or nested emit.
{
  const seen = [];
  const b = createHook({ init(id, type) { seen.push("b:" + type); } });
  const a = createHook({
    init(id, type) {
      seen.push("a:" + type);
      if (type === "outer") {
        b.enable();
        new AsyncResource("inner");
      }
    },
  });
  a.enable();
  new AsyncResource("outer");
  new AsyncResource("later");
  a.disable();
  b.disable();
  record("enable-during-init", seen);
}

// Disabling a later hook during init still lets it observe the current emit.
{
  const seen = [];
  let b;
  const a = createHook({
    init(id, type) {
      seen.push("a:" + type);
      if (type === "outer") b.disable();
    },
  });
  b = createHook({ init(id, type) { seen.push("b:" + type); } });
  a.enable();
  b.enable();
  new AsyncResource("outer");
  new AsyncResource("later");
  a.disable();
  record("disable-later-hook", seen);
}

// Nested dispatch keeps the original snapshot across two membership mutations.
{
  const seen = [];
  const c = createHook({ init(id, type) { seen.push("c:" + type); } });
  const b = createHook({
    init(id, type) {
      seen.push("b:" + type);
      if (type === "mid") {
        b.disable();
        c.enable();
        new AsyncResource("inner");
      }
    },
  });
  const a = createHook({
    init(id, type) {
      seen.push("a:" + type);
      if (type === "outer") {
        a.disable();
        b.enable();
        new AsyncResource("mid");
      }
    },
  });
  a.enable();
  new AsyncResource("outer");
  new AsyncResource("later");
  b.disable();
  c.disable();
  record("nested-two-levels", seen);
}

// Disable during before is applied before the matching after of the same resource.
{
  const seen = [];
  const a = createHook({
    before() {
      seen.push("before");
      a.disable();
    },
    after() { seen.push("after"); },
  });
  a.enable();
  new AsyncResource("resource").runInAsyncScope(() => seen.push("scope"));
  record("disable-during-before", seen);
}

// Enable during before is visible to the matching after of the same resource.
{
  const seen = [];
  const b = createHook({
    before() { seen.push("b-before"); },
    after() { seen.push("b-after"); },
  });
  const a = createHook({
    before() {
      seen.push("a-before");
      b.enable();
    },
    after() { seen.push("a-after"); },
  });
  a.enable();
  new AsyncResource("resource").runInAsyncScope(() => seen.push("scope"));
  a.disable();
  b.disable();
  record("enable-during-before", seen);
}

// Nested before/init still use the snapshot after the active hook disables itself.
{
  const seen = [];
  let nested = false;
  const a = createHook({
    init(id, type) { seen.push("init:" + type); },
    before() {
      seen.push("before");
      if (nested) return;
      nested = true;
      a.disable();
      const inner = new AsyncResource("inner");
      inner.runInAsyncScope(() => seen.push("inner-scope"));
    },
    after() { seen.push("after"); },
  });
  a.enable();
  new AsyncResource("outer").runInAsyncScope(() => seen.push("outer-scope"));
  new AsyncResource("later");
  record("disable-during-nested-before", seen);
}

// Disable then re-enable during dispatch restores the hook at the end of the list.
{
  const seen = [];
  const a = createHook({
    init(id, type) {
      seen.push("a:" + type);
      if (type === "outer") {
        a.disable();
        a.enable();
      }
    },
  });
  const b = createHook({ init(id, type) { seen.push("b:" + type); } });
  a.enable();
  b.enable();
  new AsyncResource("outer");
  new AsyncResource("later");
  a.disable();
  b.disable();
  record("reenable-moves-to-end", seen);
}

// Empty type remains illegal while the snapshot still has init hooks.
{
  const seen = [];
  const a = createHook({
    init(id, type) {
      seen.push("a:" + type);
      if (type === "outer") {
        a.disable();
        try { new AsyncResource(""); seen.push("empty-ok"); }
        catch (error) { seen.push("empty:" + error.code); }
      }
    },
  });
  a.enable();
  new AsyncResource("outer");
  try { new AsyncResource(""); seen.push("later-empty-ok"); }
  catch (error) { seen.push("later-empty:" + error.code); }
  record("empty-type", seen);
}

// Public hook is the callback receiver; this.disable() stops later independent emissions.
{
  const seen = [];
  const h = createHook({
    init(id, type) {
      if (type === "test") {
        seen.push(this === h);
        this.disable();
      }
    },
  });
  h.enable();
  new AsyncResource("test");
  new AsyncResource("test");
  assert.deepEqual(seen, [true]);
  record("this-disable", seen);
}

// Receiver identity holds for every async_hooks callback, and captured functions stay fixed.
{
  const seen = [];
  const callbacks = {
    init(id, type) {
      if (type === "recv" || type === "later") seen.push(["init", type, this === h]);
    },
    before() { seen.push(["before", this === h]); },
    after() { seen.push(["after", this === h]); },
    promiseResolve() { seen.push(["resolve", this === h]); },
  };
  const h = createHook(callbacks);
  callbacks.init = function () { seen.push(["replaced-source"]); };
  h.init = function () { seen.push(["replaced-public"]); };
  h.enable();
  const resource = new AsyncResource("recv");
  resource.runInAsyncScope(() => {});
  h.disable();
  record("callback-receiver", seen);
}

function finish() {
  console.log(JSON.stringify(results));
}

// Destroy is delivered on the first runtime checkpoint, so queue these at top level.
const destroySeen = [];
const destroyIds = new Map();
const destroyB = createHook({
  init(id, type) {
    if (type === "inner" || type === "later") {
      destroyIds.set(id, type);
      destroySeen.push("b-init:" + type);
    }
  },
  destroy(id) {
    if (destroyIds.has(id)) destroySeen.push("b-destroy:" + destroyIds.get(id));
  },
});
let destroyMutated = false;
const destroyA = createHook({
  init(id, type) {
    if (type === "gone" || type === "inner" || type === "later") {
      destroyIds.set(id, type);
      destroySeen.push("a-init:" + type);
    }
  },
  destroy(id) {
    if (destroyIds.get(id) !== "gone" || destroyMutated) return;
    destroyMutated = true;
    destroySeen.push("a-destroy:gone");
    destroyA.disable();
    destroyB.enable();
    const inner = new AsyncResource("inner");
    inner.emitDestroy();
  },
});
destroyA.enable();
const gone = new AsyncResource("gone");
gone.emitDestroy();

const destroyReceiverSeen = [];
const destroyReceiverIds = new Map();
const destroyReceiver = createHook({
  init(id, type) {
    if (type === "gone-recv" || type === "later-destroy") {
      destroyReceiverIds.set(id, type);
      destroyReceiverSeen.push(["init", type, this === destroyReceiver]);
    }
  },
  destroy(id) {
    if (!destroyReceiverIds.has(id)) return;
    destroyReceiverSeen.push(["destroy", destroyReceiverIds.get(id), this === destroyReceiver]);
    this.disable();
  },
});
destroyReceiver.enable();
new AsyncResource("gone-recv").emitDestroy();

setTimeout(() => {
  new AsyncResource("later");
  destroyB.disable();
  record("destroy", destroySeen);
  new AsyncResource("later-destroy");
  record("this-disable-destroy", destroyReceiverSeen);
  startPromiseInit();
}, 5);

function startPromiseInit() {
  const seen = [];
  const b = createHook({
    init(id, type) {
      if (type === "PROMISE" || type === "inner" || type === "later") seen.push("b:" + type);
    },
  });
  const a = createHook({
    init(id, type) {
      if (type !== "PROMISE" && type !== "inner" && type !== "later") return;
      seen.push("a:" + type);
      if (type === "PROMISE") {
        a.disable();
        b.enable();
        new AsyncResource("inner");
      }
    },
  });
  a.enable();
  Promise.resolve();
  setImmediate(() => {
    new AsyncResource("later");
    b.disable();
    record("promise-init", seen);
    afterPromiseInit();
  });
}

function afterPromiseInit() {
  const seen = [];
  const b = createHook({
    init(id, type) {
      if (type === "PROMISE" || type === "inner" || type === "later") seen.push("b:" + type);
    },
    promiseResolve() { seen.push("b-resolve"); },
  });
  const a = createHook({
    init(id, type) {
      if (type === "PROMISE" || type === "inner" || type === "later") seen.push("a:" + type);
    },
    promiseResolve() {
      seen.push("a-resolve");
      a.disable();
      b.enable();
      new AsyncResource("inner");
    },
  });
  a.enable();
  Promise.resolve().then(() => {});
  setImmediate(() => {
    new AsyncResource("later");
    b.disable();
    record("promise-resolve", seen);
    startReceiverDisable();
  });
}

function startReceiverDisable() {
  const seen = [];
  const beforeHook = createHook({
    init(id, type) { if (type === "before" || type === "later-before") seen.push("init:" + type); },
    before() {
      seen.push(this === beforeHook);
      this.disable();
    },
  });
  beforeHook.enable();
  new AsyncResource("before").runInAsyncScope(() => {});
  new AsyncResource("later-before");

  const afterHook = createHook({
    init(id, type) { if (type === "after" || type === "later-after") seen.push("init:" + type); },
    after() {
      seen.push(this === afterHook);
      this.disable();
    },
  });
  afterHook.enable();
  new AsyncResource("after").runInAsyncScope(() => {});
  new AsyncResource("later-after");
  record("this-disable-before-after", seen);
  startResolveReceiver();
}

function startResolveReceiver() {
  const seen = [];
  const h = createHook({
    init(id, type) {
      if (type === "PROMISE" || type === "later-resolve") seen.push(["init", type, this === h]);
    },
    promiseResolve() {
      seen.push(["resolve", this === h]);
      this.disable();
    },
  });
  h.enable();
  Promise.resolve();
  setImmediate(() => {
    new AsyncResource("later-resolve");
    Promise.resolve();
    setImmediate(() => {
      record("this-disable-resolve", seen);
      finish();
    });
  });
}
