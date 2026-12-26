"use strict";

const assert = require("node:assert/strict");
const domain = require("node:domain");
const { EventEmitter } = require("node:events");
const { readFile } = require("node:fs");

const observations = [];
let remaining = 4;

function finish() {
  remaining--;
  if (remaining !== 0) return;
  setImmediate(() => {
    assert(!domain.active);
    console.log(JSON.stringify(observations, null, 2));
  });
}

for (const name of ["first", "second"]) {
  const scope = domain.create();
  scope.on("error", error => {
    assert.equal(error.domain, scope);
    assert.notEqual(process.domain, scope);
    observations.push({ name, event: "error", message: error.message });
    finish();
  });

  scope.run(() => {
    const emitter = new EventEmitter();
    assert.equal(emitter.domain, scope);
    emitter.on("ready", () => {
      assert.equal(domain.active, scope);
      observations.push({ name, event: "emitter" });
    });

    readFile(__filename, error => {
      assert.ifError(error);
      assert.equal(process.domain, scope);
      emitter.emit("ready");
      observations.push({ name, event: "file" });
      throw new Error(name + " filesystem callback failed");
    });

    setTimeout(() => {
      assert.equal(domain.active, scope);
      observations.push({ name, event: "timer" });
      throw new Error(name + " timer failed");
    }, 2);
  });
  assert(!domain.active);
}
