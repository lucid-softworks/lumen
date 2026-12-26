"use strict";

const assert = require("node:assert/strict");
const {
  AsyncLocalStorage,
  AsyncResource,
  createHook,
  executionAsyncId,
  executionAsyncResource,
  triggerAsyncId,
} = require("node:async_hooks");
const { EventEmitterAsyncResource } = require("node:events");
const { setTimeout: delay } = require("node:timers/promises");

const storage = new AsyncLocalStorage();
const events = [];
const jobs = new Map();
const hook = createHook({
  init(id, type, trigger) {
    if (type === "ExamplePoolJob") {
      jobs.set(id, storage.getStore());
      events.push({ event: "init", job: jobs.get(id), trigger });
    }
  },
  before(id) {
    if (jobs.has(id)) events.push({ event: "before", job: jobs.get(id) });
  },
  after(id) {
    if (jobs.has(id)) events.push({ event: "after", job: jobs.get(id) });
  },
  destroy(id) {
    if (jobs.has(id)) {
      events.push({ event: "destroy", job: jobs.get(id) });
      jobs.delete(id);
    }
  },
}).enable();

class WorkPool {
  #pending = [];
  #running = 0;
  #capacity;
  #schedule;
  #scheduled = false;

  constructor(capacity) {
    this.#capacity = capacity;
    // The dispatcher belongs to the pool, while each submitted job owns a separate context.
    this.#schedule = AsyncLocalStorage.bind(() => {
      if (this.#scheduled) return;
      this.#scheduled = true;
      setImmediate(() => {
        this.#scheduled = false;
        this.#drain();
      });
    });
  }

  submit(callback) {
    const resource = new AsyncResource("ExamplePoolJob", { requireManualDestroy: true });
    return new Promise((resolve, reject) => {
      this.#pending.push({ resource, callback, resolve, reject });
      this.#schedule();
    });
  }

  #drain() {
    while (this.#running < this.#capacity && this.#pending.length) {
      const job = this.#pending.shift();
      this.#running++;
      job.resource.runInAsyncScope(async () => {
        try {
          assert.equal(executionAsyncId(), job.resource.asyncId());
          assert.equal(triggerAsyncId(), job.resource.triggerAsyncId());
          assert.equal(executionAsyncResource(), job.resource);
          job.resolve(await job.callback());
        } catch (error) {
          job.reject(error);
        } finally {
          job.resource.emitDestroy();
          this.#running--;
          this.#schedule();
        }
      });
    }
  }
}

async function main() {
  const pool = new WorkPool(2);
  const emitter = storage.run("emitter-owner", () => new EventEmitterAsyncResource({
    name: "ExamplePoolNotifications",
    requireManualDestroy: true,
  }));
  emitter.on("complete", () => assert.equal(storage.getStore(), "emitter-owner"));

  const pending = ["alpha", "beta", "reject", "gamma"].map(name => storage.run(name, () => {
    return pool.submit(async () => {
      await delay(name === "alpha" ? 5 : 1);
      assert.equal(storage.getStore(), name);
      if (name === "reject") throw new Error("Expected job failure");
      emitter.emit("complete");
      return name;
    });
  }));
  const results = await Promise.allSettled(pending);
  assert.equal(results[2].status, "rejected");
  assert.equal(storage.getStore(), undefined);
  emitter.emitDestroy();
  await new Promise(resolve => setImmediate(resolve));
  hook.disable();
  assert.equal(jobs.size, 0, "A submitted job was not destroyed");
  console.log(JSON.stringify({ results, events }, null, 2));
}

main().catch(error => {
  hook.disable();
  console.error(error);
  process.exitCode = 1;
});
