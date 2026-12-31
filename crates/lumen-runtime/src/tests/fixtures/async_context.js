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

storage.run("outer", () => {
  storage.exit(() => {
    storage.exit(() => storage.enterWith("changed"));
    assert.equal(storage.getStore(), "changed");
    console.log(storage.getStore());
  });
  assert.equal(storage.getStore(), "outer");
  console.log(storage.getStore());
});
assert.equal(storage.getStore(), undefined);

function checkDefaultValueExit(expectedStore) {
  const failure = new Error("exit callback");
  const result = other.exit(value => {
    assert.equal(other.getStore(), undefined, "exit must suppress defaultValue");
    assert.equal(storage.getStore(), "companion", "exit must preserve other stores");
    other.exit(() => assert.equal(other.getStore(), undefined, "nested exit store"));
    other.run("nested", () => {
      assert.equal(other.getStore(), "nested");
      assert.throws(() => other.exit(() => {
        assert.equal(other.getStore(), undefined, "throwing nested exit store");
        throw failure;
      }), error => error === failure);
      assert.equal(other.getStore(), "nested", "throwing exit must restore nested store");
    });
    assert.equal(other.getStore(), undefined, "run must restore the explicit undefined store");
    return value;
  }, 42);
  assert.equal(result, 42, "exit must forward arguments and return the callback result");
  assert.equal(other.getStore(), expectedStore, "exit must restore caller store");
  assert.throws(() => other.exit(() => {
    assert.equal(other.getStore(), undefined, "throwing exit must suppress defaultValue");
    throw failure;
  }), error => error === failure);
  assert.equal(other.getStore(), expectedStore, "throwing exit must restore caller store");
  assert.equal(storage.getStore(), "companion", "throwing exit must preserve other stores");
}

storage.run("companion", () => {
  checkDefaultValueExit("default");
  other.run("outer", () => checkDefaultValueExit("outer"));
  other.run(undefined, () => checkDefaultValueExit(undefined));
  assert.equal(other.getStore(), "default");
});
assert.equal(storage.getStore(), undefined);

const sharedStore = {};
const runCases = [
  { store: sharedStore },
  { store: "outer" },
  { store: undefined },
  { store: undefined, defaultValue: "default" },
  { store: "default", defaultValue: "default" },
  { store: sharedStore, defaultValue: sharedStore },
  { store: NaN },
];

for (const { store, defaultValue } of runCases) {
  for (const operation of ["disable", "enterWith"]) {
    for (const throwing of [false, true]) {
      const local = new AsyncLocalStorage({ defaultValue });
      const companion = new AsyncLocalStorage();
      const failure = new Error("identical-store callback");
      const isolate = new AsyncResource("IdenticalStoreTest");
      isolate.runInAsyncScope(() => {
        companion.enterWith("companion");
        local.run(store, () => {
          function callback(first, second) {
            "use strict";
            assert.equal(this, null, "run callback receiver");
            assert.equal(first, 3);
            assert.equal(second, 4);
            assert(Object.is(local.getStore(), store), "identical store inside nested run");
            assert.equal(companion.getStore(), "companion");
            if (operation === "disable") local.disable();
            else local.enterWith("changed");
            companion.enterWith("companion changed");
            if (throwing) throw failure;
            return 7;
          }

          if (throwing) {
            assert.throws(() => local.run(store, callback, 3, 4), error => error === failure);
          } else {
            assert.equal(local.run(store, callback, 3, 4), 7);
          }
          const expected = operation === "disable" ? defaultValue : "changed";
          assert(Object.is(local.getStore(), expected), "nested run must preserve store changes");
          assert.equal(companion.getStore(), "companion changed");
        });
        const expected = Object.is(store, defaultValue) && operation === "enterWith"
          ? "changed" : defaultValue;
        assert(Object.is(local.getStore(), expected), "outer run restoration");
      });
      isolate.emitDestroy();
      assert.equal(local.getStore(), defaultValue);
      assert.equal(companion.getStore(), undefined);
    }
  }
}

// Equal-looking objects and signed zero are distinct stores under Node's Object.is check.
for (const [outer, inner] of [[{}, {}], [0, -0], [-0, 0]]) {
  const local = new AsyncLocalStorage();
  local.run(outer, () => {
    assert.throws(() => local.run(inner, () => {
      assert(Object.is(local.getStore(), inner));
      local.enterWith("changed");
      throw new Error("different store");
    }), /different store/);
    assert(Object.is(local.getStore(), outer), "different store must restore its caller");
  });
  assert.equal(local.getStore(), undefined);
}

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

{
  const companion = new AsyncLocalStorage();
  companion.enterWith("keep");
  for (let i = 0; i < 100; i++) {
    const fresh = new AsyncLocalStorage();
    fresh.run(i, () => {
      assert.equal(fresh.getStore(), i);
      companion.enterWith("keep-" + i);
    });
    assert.equal(fresh.getStore(), undefined);
    assert.equal(companion.getStore(), "keep-" + i);
  }
  try {
    new AsyncLocalStorage().run("throw", () => { throw new Error("fresh"); });
  } catch (error) {
    assert.equal(error.message, "fresh");
  }
  assert.equal(companion.getStore(), "keep-99");
}

{
  const explicit = new AsyncLocalStorage({ defaultValue: "def" });
  explicit.enterWith(undefined);
  assert.equal(explicit.getStore(), undefined);
  explicit.run("value", () => assert.equal(explicit.getStore(), "value"));
  assert.equal(explicit.getStore(), undefined, "explicit undefined must be restored");
  explicit.disable();
  assert.equal(explicit.getStore(), "def");
  explicit.run("value", () => {});
  assert.equal(explicit.getStore(), "def", "absent binding must not become defaultValue");
}

{
  const local = new AsyncLocalStorage();
  const companion = new AsyncLocalStorage();
  local.run("outer", () => {
    companion.enterWith("c1");
    local.exit(() => {
      companion.enterWith("c2");
      local.run("inner", () => companion.enterWith("c3"));
      assert.equal(local.getStore(), undefined);
      assert.equal(companion.getStore(), "c3");
    });
    assert.equal(local.getStore(), "outer");
    assert.equal(companion.getStore(), "c3");
  });
  assert.equal(local.getStore(), undefined);
  assert.equal(companion.getStore(), "c3");
}

{
  const local = new AsyncLocalStorage();
  const store = {};
  local.run(store, () => {
    local.run(store, () => local.enterWith("changed"));
    assert.equal(local.getStore(), "changed");
  });
  assert.equal(local.getStore(), undefined);
}

{
  const local = new AsyncLocalStorage();
  {
    using scope = local.withScope("test");
    assert.equal(local.getStore(), "test");
    assert.equal(scope.constructor.name, "RunScope");
    assert.equal(typeof scope.dispose, "function");
    assert.equal(typeof scope[Symbol.dispose], "function");
  }
  assert.equal(local.getStore(), undefined);

  local.enterWith("initial");
  {
    using scope = local.withScope("scoped");
    assert.equal(local.getStore(), "scoped");
  }
  assert.equal(local.getStore(), "initial");

  const scope = local.withScope("manual");
  assert.equal(local.getStore(), "manual");
  scope.dispose();
  assert.equal(local.getStore(), "initial");
  local.enterWith("later");
  scope.dispose();
  assert.equal(local.getStore(), "later");
}

{
  const local = new AsyncLocalStorage({ defaultValue: "def" });
  {
    using scope = local.withScope("custom");
    assert.equal(local.getStore(), "custom");
  }
  assert.equal(local.getStore(), "def");
  local.enterWith(undefined);
  {
    using scope = local.withScope("custom");
    assert.equal(local.getStore(), "custom");
  }
  assert.equal(local.getStore(), undefined);
}

{
  const local = new AsyncLocalStorage();
  const companion = new AsyncLocalStorage();
  companion.enterWith("keep");
  {
    using scope = local.withScope("scoped");
    companion.enterWith("changed");
    local.enterWith("inside");
  }
  assert.equal(local.getStore(), undefined);
  assert.equal(companion.getStore(), "changed");
}

{
  const local = new AsyncLocalStorage();
  assert.throws(() => {
    using scope = local.withScope("during");
    throw new Error("scope");
  }, /scope/);
  assert.equal(local.getStore(), undefined);
}

const first = storage.run("first", () => other.run("one", () => work("first")));
const second = storage.run("second", () => other.run("two", () => work("second")));
Promise.all([first, second]).then(() => {
  observe("outside");
  console.log(JSON.stringify(observations.sort((left, right) => left[0].localeCompare(right[0]))));
});
