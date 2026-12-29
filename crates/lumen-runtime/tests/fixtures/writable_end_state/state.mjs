import assert from "node:assert/strict";
import http from "node:http";
import { Duplex, PassThrough, Transform, Writable } from "node:stream";

const state = s => [s.writableEnded, s.writableFinished, s.writableCorked];
const done = (chunk, encoding, callback) => callback();
const streams = {
  Writable: new Writable({ write: done }),
  Duplex: new Duplex({ read() {}, write: done }),
  Transform: new Transform({ transform: (chunk, encoding, callback) => callback() }),
  PassThrough: new PassThrough(),
};
for (const [name, stream] of Object.entries(streams)) {
  assert.deepEqual(state(stream), [false, false, 0], name);
  stream.cork();
  stream.cork();
  assert.deepEqual(state(stream), [false, false, 2], name);
  const finished = new Promise(resolve => stream.on("finish", () => resolve(state(stream))));
  stream.end();
  assert.deepEqual(state(stream), [true, false, 0], name);
  assert.deepEqual(await finished, [true, true, 0], name);
}

// Assert after the server closes: a failure while it listens would hang the run.
const seen = {};
const flags = message => [message.writableEnded, message.writableFinished];
const server = http.createServer((request, response) => {
  seen.responseOpen = flags(response);
  response.on("finish", () => { seen.responseFinished = flags(response); });
  response.end("ok");
  seen.responseEnded = response.writableEnded;
});
await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
const request = http.request({ host: "127.0.0.1", port: server.address().port });
seen.requestOpen = flags(request);
const response = new Promise(resolve => request.on("response", resolve));
request.end();
seen.requestEnded = request.writableEnded;
const incoming = await response;
incoming.resume();
await new Promise(resolve => incoming.on("end", resolve));
seen.requestFinished = flags(request);
await new Promise(resolve => server.close(resolve));
assert.deepEqual(seen, {
  requestOpen: [false, false],
  requestEnded: true,
  responseOpen: [false, false],
  responseEnded: true,
  responseFinished: [true, true],
  requestFinished: [true, true],
});

globalThis.passed = true;
