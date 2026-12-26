const assert = require("node:assert/strict");
const { AsyncLocalStorage, AsyncResource, createHook, executionAsyncId } = require("node:async_hooks");
const { promiseHooks } = require("node:v8");

const results = {};
function record(name, value) { results[name] = value; }
function codeOf(fn) {
  try {
    const result = fn();
    if (typeof result === "function") result();
    return "ok";
  } catch (error) {
    return error.code || error.name;
  }
}

{
  const a = new AsyncLocalStorage();
  const b = new AsyncLocalStorage();
  const seen = [];
  b.enterWith("b0");
  a.run("a1", () => {
    b.enterWith("b1");
    a.run("a2", () => { b.enterWith("b2"); });
    seen.push(a.getStore(), b.getStore());
    try {
      a.run("a3", () => {
        b.enterWith("b3");
        throw new Error("x");
      });
    } catch {}
    seen.push(a.getStore(), b.getStore());
    a.exit(() => { b.enterWith("b-exit"); });
    seen.push(a.getStore(), b.getStore());
  });
  seen.push(a.getStore(), b.getStore());
  record("als-independent", seen);
}

{
  const a = new AsyncLocalStorage({ defaultValue: "def" });
  const seen = [a.getStore()];
  a.run("x", () => seen.push(a.getStore()));
  seen.push(a.getStore());
  a.run("def", () => { a.enterWith("changed"); });
  seen.push(a.getStore());
  record("als-default", seen);
}

record("als-options", [
  codeOf(() => new AsyncLocalStorage(null)),
  codeOf(() => new AsyncLocalStorage([])),
  codeOf(() => new AsyncLocalStorage(() => {})),
]);

record("empty-type", (() => {
  const seen = [];
  seen.push(codeOf(() => new AsyncResource("")));
  const before = createHook({ before() {} }).enable();
  seen.push(codeOf(() => new AsyncResource("")));
  before.disable();
  const init = createHook({ init() {} }).enable();
  seen.push(codeOf(() => new AsyncResource("")));
  init.disable();
  return seen;
})());

{
  const seen = [];
  const resource = new AsyncResource("scope");
  const hook = createHook({
    before(id) { if (id === resource.asyncId()) seen.push("before"); },
    after(id) { if (id === resource.asyncId()) seen.push("after"); },
  }).enable();
  const caller = executionAsyncId();
  try { resource.runInAsyncScope(null); seen.push("no-throw"); }
  catch (error) { seen.push(executionAsyncId() === caller ? "caller" : "leaked"); }
  hook.disable();
  record("invalid-scope-callback", seen);
}

{
  const types = [];
  const hook = createHook({ init(id, type) { if (!["PROMISE", "Immediate", "TickObject", "Timeout"].includes(type)) types.push(type); } }).enable();
  AsyncResource.bind(function () {});
  AsyncResource.bind(function hello() {});
  AsyncResource.bind(function hello() {}, "");
  AsyncResource.bind(function hello() {}, undefined);
  AsyncResource.bind(function hello() {}, "custom");
  hook.disable();
  const bound = new AsyncResource("bind").bind(function named(a, b) {});
  const length = Object.getOwnPropertyDescriptor(bound, "length");
  const asyncResource = Object.getOwnPropertyDescriptor(bound, "asyncResource");
  record("bind", {
    types,
    length: [length.value, length.writable, length.enumerable, length.configurable],
    asyncResource: [asyncResource.enumerable, asyncResource.configurable, typeof asyncResource.get, typeof asyncResource.set],
  });
}

record("createHook-args", [
  codeOf(() => createHook()),
  codeOf(() => createHook(null)),
  codeOf(() => createHook({ trackPromises: 1 })),
  codeOf(() => createHook({ trackPromises: false, promiseResolve() {} })),
  codeOf(() => createHook({ trackPromises: false })),
  codeOf(() => createHook({ trackPromises: true })),
]);

record("v8-validate", [
  codeOf(() => promiseHooks.createHook({ init: null })),
  codeOf(() => promiseHooks.createHook({ init: async () => {} })),
  codeOf(() => promiseHooks.onInit(async () => {})),
  codeOf(() => promiseHooks.createHook({ init: function* () {} })),
  codeOf(() => promiseHooks.createHook()),
]);

function finish() {
  console.log(JSON.stringify(results));
}

{
  const seen = [];
  const silent = createHook({
    trackPromises: false,
    init(id, type) { if (type === "res" || type === "PROMISE") seen.push("no:" + type); },
    before() { seen.push("no-before"); },
  }).enable();
  const tracking = createHook({
    init(id, type) { if (type === "PROMISE") seen.push("yes:PROMISE"); },
  }).enable();
  new AsyncResource("res");
  Promise.resolve().then(() => {
    record("trackPromises", seen.filter(item => item.includes("PROMISE") || item.includes("res") || item.includes("before")));
    silent.disable();
    tracking.disable();
    const preexisting = Promise.resolve("late");
    preexisting.then(value => value);
    const late = [];
    let freshParent;
    let freshParentId;
    const lateHook = createHook({
      init(id, type, trigger, resource) {
        if (type !== "PROMISE") return;
        if (resource === preexisting) late.push("init-parent");
        else late.push("init-other");
        if (resource === freshParent) freshParentId = id;
        else if (freshParentId !== undefined && late.childTrigger === undefined) late.childTrigger = trigger;
      },
      before() { late.push("before"); },
      after() { late.push("after"); },
      promiseResolve() { late.push("resolve"); },
    }).enable();
    freshParent = Promise.resolve("parent");
    freshParent.then(() => {});
    setImmediate(() => {
      lateHook.disable();
      record("late-promise-hooks", {
        sawParentInit: late.includes("init-parent"),
        otherInits: late.filter(item => item === "init-other").length,
        sawBefore: late.includes("before"),
        sawAfter: late.includes("after"),
        sawResolve: late.includes("resolve"),
        childTriggerMatchesParent: late.childTrigger === freshParentId,
      });
      const a = new AsyncLocalStorage();
      const b = new AsyncLocalStorage();
      a.run("a1", () => {
        b.enterWith("b1");
        a.run("a2", () => {
          Promise.resolve().then(() => {
            record("als-async-inner", [a.getStore(), b.getStore()]);
          });
        });
        Promise.resolve().then(() => {
          record("als-async-outer", [a.getStore(), b.getStore()]);
          const { executionAsyncResource } = require("node:async_hooks");
          const storage = new AsyncLocalStorage();
          const resource = storage.run("bound-store", () => new AsyncResource("r"));
          const bound = resource.bind(() => [executionAsyncResource() === resource, storage.getStore()]);
          bound.asyncResource = 42;
          const first = [bound.asyncResource, bound()];
          bound.asyncResource = "again";
          record("bind-asyncResource", {
            first,
            second: [bound.asyncResource, bound()],
            original: bound()[0] && resource.asyncId() > 0,
          });
          setImmediate(finish);
        });
      });
    });
  });
}
