const assert = require("node:assert/strict");
const { AsyncLocalStorage, AsyncResource } = require("node:async_hooks");
const fs = require("node:fs");
const originalThen = Promise.prototype.then;
const storage = new AsyncLocalStorage();
const other = new AsyncLocalStorage({ defaultValue: "default", name: "other" });
const observations = [];
function observe(name) {
  observations.push([name, storage.getStore(), other.getStore()]);
}

assert.equal(other.name, "other");
assert.equal(other.getStore(), "default");
assert.equal(storage.getStore(), undefined);
assert.equal(Promise.prototype.then, originalThen);

const bound = storage.run("bound", () => AsyncLocalStorage.bind(function (value) {
  assert.equal(this.marker, "receiver");
  return storage.getStore() + value;
}));
assert.equal(bound.call({ marker: "receiver" }, "!"), "bound!");
const snapshot = storage.run("snapshot", () => AsyncLocalStorage.snapshot());
assert.equal(snapshot(() => storage.getStore()), "snapshot");

storage.run("outer", () => {
  assert.throws(() => storage.run("inner", () => { throw new Error("expected"); }));
  assert.equal(storage.getStore(), "outer");
  storage.exit(() => assert.equal(storage.getStore(), undefined));
  assert.equal(storage.getStore(), "outer");
});
assert.equal(storage.getStore(), undefined);

const resource = storage.run("resource", () => new AsyncResource("ContextTest"));
assert.equal(storage.run("caller", () => resource.runInAsyncScope(() => storage.getStore())), "resource");
assert.equal(storage.getStore(), undefined);
resource.emitDestroy();

async function work(name) {
  observe(name + ":start");
  await Promise.resolve();
  observe(name + ":await");
  await Reflect.apply(originalThen, Promise.resolve(), [() => {
    observe(name + ":saved-then");
  }]);
  await new Promise(resolve => process.nextTick(() => {
    observe(name + ":tick");
    resolve();
  }));
  await new Promise(resolve => queueMicrotask(() => {
    observe(name + ":microtask");
    resolve();
  }));
  await new Promise(resolve => setImmediate(() => {
    observe(name + ":immediate");
    resolve();
  }));
  await new Promise(resolve => setTimeout(() => {
    observe(name + ":timer");
    resolve();
  }, 1));
  await new Promise((resolve, reject) => fs.readFile(fixturePath, error => {
    observe(name + ":fs-callback");
    if (error) reject(error);
    else resolve();
  }));
  await fs.promises.readFile(fixturePath);
  observe(name + ":fs-promise");
  await new Promise(resolve => fs.readFile(fixturePath + ".missing", error => {
    assert(error);
    observe(name + ":fs-error");
    resolve();
  }));
  try {
    await Promise.reject("rejected");
  } catch (error) {
    assert.equal(error, "rejected");
    observe(name + ":catch");
  }
  async function* values() {
    await null;
    observe(name + ":generator");
    yield name;
  }
  for await (const value of values()) assert.equal(value, name);
}

const first = storage.run("first", () => other.run("one", () => work("first")));
const second = storage.run("second", () => other.run("two", () => work("second")));
Promise.all([first, second]).then(() => {
  observe("outside");
  console.log(JSON.stringify(observations.sort((left, right) => left[0].localeCompare(right[0]))));
});
