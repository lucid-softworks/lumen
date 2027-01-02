import assert from "node:assert/strict";
import { Duplex, Transform } from "node:stream";

const turn = () => new Promise(resolve => setImmediate(resolve));

// A write reentered from the first corked hook queues behind the
// rest of the cork buffer admitted at uncork(), in callback order.
{
  const events = [];
  const d = new Duplex({
    read() {},
    write(chunk, _encoding, cb) {
      events.push(String(chunk));
      if (String(chunk) === "a") this.write("c");
      cb();
    },
  });
  d.cork();
  d.write("a", () => events.push("cb:a"));
  d.write("b", () => events.push("cb:b"));
  d.uncork();
  await turn();
  await turn();
  assert.deepEqual(events, ["a", "b", "c", "cb:a", "cb:b"]);
}

// The same ordering holds when the first callback is held, so the
// reentrant write arrives while the admitted entries are pending.
{
  const seen = [];
  const d = new Duplex({
    read() {},
    write(chunk, _encoding, cb) {
      seen.push(String(chunk));
      if (String(chunk) === "a") {
        this.write("c");
        setImmediate(cb);
      } else cb();
    },
  });
  d.cork();
  d.write("a");
  d.write("b");
  d.uncork();
  await turn();
  await turn();
  await turn();
  assert.deepEqual(seen, ["a", "b", "c"]);
}

// Multiple reentrant writes queue behind the admitted buffer too.
{
  const seen = [];
  const d = new Duplex({
    read() {},
    write(chunk, _encoding, cb) {
      seen.push(String(chunk));
      if (String(chunk) === "a") {
        this.write("c");
        this.write("d");
      }
      cb();
    },
  });
  d.cork();
  d.write("a");
  d.write("b");
  d.uncork();
  await turn();
  await turn();
  assert.deepEqual(seen, ["a", "b", "c", "d"]);
}

// Transform dispatch shares the same admission ordering.
{
  const seen = [];
  const d = new Transform({
    transform(chunk, _encoding, cb) {
      seen.push(String(chunk));
      if (String(chunk) === "a") this.write("c");
      cb(null, chunk);
    },
  });
  d.cork();
  d.write("a");
  d.write("b");
  d.uncork();
  await turn();
  await turn();
  assert.deepEqual(seen, ["a", "b", "c"]);
}

// A nested cork still holds the whole buffer until fully uncorked.
{
  const seen = [];
  const d = new Duplex({
    read() {},
    write(chunk, _encoding, cb) { seen.push(String(chunk)); cb(); },
  });
  d.cork();
  d.cork();
  d.write("a");
  d.write("b");
  d.uncork();
  assert.deepEqual(seen, []);
  d.uncork();
  await turn();
  assert.deepEqual(seen, ["a", "b"]);
}

globalThis.passed = true;
