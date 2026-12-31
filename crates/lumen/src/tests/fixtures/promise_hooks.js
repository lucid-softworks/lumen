// Shared with the Node.js oracle. The host supplies installHooks.
var ids = new WeakMap();
var next = 1;
var log = [];
var on = false;
var onSettled;
function id(promise) {
  if (!ids.has(promise)) ids.set(promise, "P" + next++);
  return ids.get(promise);
}
installHooks({
  init(promise, parent) {
    if (on) log.push("init " + id(promise) + (parent ? " <- " + id(parent) : ""));
  },
  before(promise) { if (on) log.push("before " + id(promise)); },
  after(promise) { if (on) log.push("after " + id(promise)); },
  settled(promise) {
    if (on) log.push("settled " + id(promise));
    if (onSettled) onSettled(promise);
  },
});
var scenarios = {
  then() {
    const promise = Promise.resolve(1);
    log.push("-- then");
    promise.then(() => { log.push("cb"); });
  },
  ctor() {
    new Promise(resolve => {
      log.push("executor");
      resolve(1);
    });
  },
  pendingThen() {
    let resolve;
    const promise = new Promise(callback => { resolve = callback; });
    promise.then(() => { log.push("cb"); });
    log.push("-- resolve");
    resolve(2);
  },
  reject() {
    Promise.reject(1).catch(() => { log.push("cb"); });
  },
  thenable() {
    new Promise(resolve => resolve({
      then(callback) {
        log.push("thenable.then");
        callback(1);
      },
    })).then(() => { log.push("cb"); });
  },
  resolveWithPromise() {
    const inner = Promise.resolve(1);
    log.push("-- outer");
    new Promise(resolve => resolve(inner)).then(() => { log.push("cb"); });
  },
  asyncFn() {
    async function run() {
      log.push("body");
      await null;
      log.push("after await");
      return 1;
    }
    run().then(() => { log.push("cb"); });
  },
  asyncAwaitPromise() {
    const promise = Promise.resolve(1);
    async function run() {
      await promise;
      log.push("resumed");
    }
    log.push("-- call");
    run();
  },
  asyncThrow() {
    async function run() {
      await null;
      throw new Error("x");
    }
    run().catch(() => { log.push("caught"); });
  },
  asyncAwaitRejected() {
    async function run() {
      try {
        await Promise.reject(1);
      } catch {
        log.push("caught");
      }
    }
    run();
  },
  asyncReturnPromise() {
    async function run() { return Promise.resolve(1); }
    run().then(() => { log.push("cb"); });
  },
  all() {
    Promise.all([Promise.resolve(1), 2]).then(() => { log.push("cb"); });
  },
  race() {
    Promise.race([Promise.resolve(1)]).then(() => { log.push("cb"); });
  },
  finally() {
    Promise.resolve(1).finally(() => { log.push("fin"); });
  },
  registerDuringSettlement() {
    let resolve;
    const target = new Promise(callback => { resolve = callback; });
    target.then(() => { log.push("old reaction"); });
    onSettled = promise => {
      if (promise !== target) return;
      onSettled = undefined;
      target.then(() => { log.push("new reaction"); });
    };
    resolve(1);
  },
  handleDuringRejection() {
    let reject;
    const target = new Promise((resolve, callback) => { reject = callback; });
    onSettled = promise => {
      if (promise !== target) return;
      onSettled = undefined;
      target.catch(() => { log.push("caught in settlement hook"); });
    };
    reject("expected");
  },
  asyncGen() {
    async function* values() {
      yield 1;
      await null;
      yield 2;
    }
    (async () => {
      for await (const value of values()) log.push("v" + value);
    })();
  },
};
function runScenario(name) {
  log.length = 0;
  next = 1;
  on = true;
  scenarios[name]();
}
function report(name) {
  on = false;
  return "## " + name + "\n" + log.join("\n");
}
