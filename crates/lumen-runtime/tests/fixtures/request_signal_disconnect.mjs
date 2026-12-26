import assert from "node:assert/strict";
import { createConnection } from "node:net";

const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const within = (promise, label) => {
  let timer;
  const expired = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error("timed out: " + label)), 20000);
  });
  return Promise.race([promise, expired]).finally(() => clearTimeout(timer));
};
const get = path => `GET ${path} HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive\r\n\r\n`;

const routes = {};
const server = Bun.serve({
  hostname: "127.0.0.1",
  port: 0,
  websocket: { open(ws) { ws.close(); } },
  fetch: (request, server) => routes[new URL(request.url).pathname](request, server),
});
const connect = bytes => new Promise((resolve, reject) => {
  const socket = createConnection(server.port, "127.0.0.1", () => {
    socket.write(bytes);
    resolve(socket);
  });
  socket.text = "";
  socket.on("data", chunk => { socket.text += chunk; });
  socket.once("error", reject);
});
const until = async (check, label) => {
  for (const deadline = Date.now() + 15000; !check();) {
    if (Date.now() > deadline) throw new Error("timed out: " + label);
    await sleep(10);
  }
};
// Runs `handle` for one request and resolves with what it returns or throws.
const serveOnce = (path, handle) => new Promise((resolve, reject) => {
  routes[path] = async (request, server) => {
    try {
      resolve(await handle(request, server));
    } catch (error) {
      reject(error);
    }
    return new Response("late");
  };
});
const aborted = signal => new Promise(resolve => signal.addEventListener("abort", resolve));
const stage = (label, run) => within(run(), label);

// Everything that can fail belongs in here: a listening server would keep the runtime alive
// and turn the failure into a hang.
try {
  // A disconnect aborts the signal and everything derived from it, once.
  await stage("disconnect", async () => {
    let entered;
    const started = new Promise(resolve => { entered = resolve; });
    const handled = serveOnce("/disconnect", async request => {
      let calls = 0;
      request.signal.onabort = () => { calls++; };
      const copies = [request.clone(), new Request(request), new Request("http://localhost/", request)];
      const detached = new Request(request, { signal: null });
      const all = Promise.all([request, ...copies].map(copy => aborted(copy.signal)));
      entered();
      await within(all, "disconnect");
      await sleep(120);
      assert.equal(calls, 1);
      assert.equal(request.signal.reason.name, "AbortError");
      for (const copy of copies) assert.equal(copy.signal.reason, request.signal.reason);
      assert.equal(detached.signal.aborted, false);
    });
    const socket = await connect(get("/disconnect"));
    await started;
    socket.destroy();
    await handled;
  });

  // Queued bytes of a pipelined request must not hide the disconnect.
  await stage("pipelined disconnect", async () => {
    let entered;
    const started = new Promise(resolve => { entered = resolve; });
    const handled = serveOnce("/pipelined-disconnect", async request => {
      const abort = aborted(request.signal);
      entered();
      await within(abort, "pipelined disconnect");
    });
    const socket = await connect(get("/pipelined-disconnect"));
    await started;
    socket.write(get("/never"));
    await sleep(50);
    socket.destroy();
    await handled;
  });

  // A signal first read after the client left is already aborted.
  await stage("late read", async () => {
    let entered, left;
    const started = new Promise(resolve => { entered = resolve; });
    const gone = new Promise(resolve => { left = resolve; });
    const handled = serveOnce("/late-read", async request => {
      Object.freeze(request);
      entered();
      await gone;
      assert.equal(request.signal.aborted, true);
      assert.equal(request.signal.reason.name, "AbortError");
    });
    const socket = await connect(get("/late-read"));
    await started;
    socket.destroy();
    await sleep(200);
    left();
    await handled;
  });

  // The signal also covers the time spent producing a streamed response body.
  await stage("streamed body", async () => {
    let entered;
    const started = new Promise(resolve => { entered = resolve; });
    const abort = new Promise(resolve => {
      routes["/stream"] = request => new Response(new ReadableStream({
        async start(controller) {
          controller.enqueue(new Uint8Array([1]));
          const done = aborted(request.signal);
          entered();
          await done;
          controller.close();
          resolve();
        },
      }));
    });
    const socket = await connect(get("/stream"));
    await started;
    socket.destroy();
    await within(abort, "stream disconnect");
  });

  // Answered requests stay un-aborted on a reused connection, including pipelined and body
  // requests, and after the client finally closes it.
  await stage("keep-alive", async () => {
    const signals = [];
    routes["/ok"] = async request => {
      signals.push(request.signal);
      const body = await request.text();
      await sleep(120);
      // Lumen reuses a connection only when the response asks for it too.
      return new Response("ok" + body, { headers: { connection: "keep-alive" } });
    };
    const post = "POST /ok HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive\r\nContent-Length: 1\r\n\r\n!";
    const socket = await connect(get("/ok") + get("/ok") + post);
    await until(() => socket.text.endsWith("ok!"), "keep-alive responses");
    assert.equal(socket.text.split("HTTP/1.1 200").length, 4);
    socket.destroy();
    await sleep(200);
    assert.equal(new Set(signals).size, 3);
    assert.deepEqual(signals.map(signal => signal.aborted), [false, false, false]);
  });

  // An upgraded connection is no longer the request's: closing it aborts nothing.
  await stage("websocket upgrade", async () => {
    let signal;
    routes["/ws"] = (request, server) => {
      signal = request.signal;
      server.upgrade(request);
    };
    const socket = new WebSocket(`ws://127.0.0.1:${server.port}/ws`);
    await within(new Promise(resolve => { socket.onclose = resolve; }), "websocket close");
    await sleep(120);
    assert.equal(signal.aborted, false);
  });

  // A graceful stop lets requests finish; a forced one aborts them, read earlier or not.
  await stage("server stop", async () => {
    let entered, finish;
    const started = new Promise(resolve => { entered = resolve; });
    const finished = new Promise(resolve => { finish = resolve; });
    let early, unread;
    routes["/early"] = async request => { early = request.signal; await finished; return new Response(); };
    routes["/unread"] = async request => { unread = request; entered(); await finished; return new Response(); };
    await connect(get("/early"));
    await until(() => early, "first request");
    await connect(get("/unread"));
    await started;
    const graceful = server.stop();
    await sleep(120);
    assert.equal(early.aborted, false);
    server.stop(true);
    assert.equal(early.aborted, true);
    assert.equal(unread.signal.aborted, true);
    finish();
    await graceful;
  });

  assert.throws(() => Request.prototype.signal, TypeError);
  assert.throws(() => Object.create(Request.prototype).signal, TypeError);
} finally {
  server.stop(true);
}
