// Run each workload in a fresh process. Time scheduling through final delivery,
// excluding runtime startup and construction of the idle timer population.
const workload = process.argv[2];
const count = 10000;
let received = 0;
let expected = count;
let start;

function complete() {
  if (++received > expected) throw Error("extra callback");
  if (received === expected) console.log(performance.now() - start);
}

function chain() {
  complete();
  if (received < expected) setImmediate(chain);
}

function unexpected() {
  throw Error("cancelled or idle callback fired");
}

if (workload === "unref") {
  for (let i = 0; i < count; ++i) setTimeout(unexpected, 60000).unref();
}

const fs = workload === "io" ? require("node:fs") : null;
start = performance.now();
switch (workload) {
  case "burst":
    for (let i = 0; i < count; ++i) setImmediate(complete);
    break;
  case "chain":
  case "unref":
    setImmediate(chain);
    break;
  case "cancel": {
    expected = count / 2;
    const handles = [];
    for (let i = 0; i < count; ++i) {
      handles.push(setImmediate(i % 2 ? complete : unexpected));
    }
    for (let i = 0; i < count; i += 2) clearImmediate(handles[i]);
    break;
  }
  case "timers":
    for (let i = 0; i < count; ++i) setTimeout(complete, 0);
    break;
  case "mixed":
    for (let i = 0; i < count / 2; ++i) {
      setImmediate(() => Promise.resolve().then(complete));
      setTimeout(complete, 0);
    }
    break;
  case "io": {
    expected = 1000;
    const onRead = (error, data) => {
      if (error || !data.length) throw error || Error("empty read");
      complete();
    };
    for (let i = 0; i < expected; ++i) fs.readFile("scripts/bench-event-loop.js", onRead);
    break;
  }
  default:
    throw Error("expected burst, chain, unref, cancel, timers, mixed or io");
}
