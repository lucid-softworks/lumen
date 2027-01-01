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
const aborted = signal => signal.aborted
  ? Promise.resolve()
  : new Promise(resolve => signal.addEventListener("abort", resolve));
const stage = (label, run) => within(run(), label).catch(error => {
  throw new Error(`${label}: ${error}`);
});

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
    const socket = await connect(
      "GET /disconnect HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive\r\nExpect: 100-continue\r\n\r\n",
    );
    await started;
    socket.destroy();
    await handled;
  });

  await stage("disconnect after reading the FIN probe", async () => {
    let signal;
    const handled = serveOnce("/drain-probe", async request => {
      signal = request.signal;
      await within(aborted(signal), "abort after draining probe");
    });
    const socket = await connect(get("/drain-probe"));
    try {
      await until(() => signal !== undefined, "handler started");
      socket.end();
      await until(() => socket.text.length > 0, "first probe");
      await sleep(150);
      assert.ok("HTTP/1.1 ".startsWith(socket.text));
      assert.equal(signal.aborted, false);
    } finally {
      socket.destroy();
    }
    await handled;
    assert.equal(signal.aborted, true);
  });

  // FIN after a complete request only closes the client's sending side. Keep the request alive
  // long enough to check its signal, then send the complete response to the half-closed client.
  await stage("half-close after complete request", async () => {
    let entered;
    const started = new Promise(resolve => { entered = resolve; });
    routes["/half-close"] = async request => {
      const signal = request.signal;
      entered();
      await sleep(300);
      assert.equal(signal.aborted, false);
      return new Response("delayed");
    };
    const socket = await connect(get("/half-close"));
    await started;
    let ticks = 0;
    const timer = setInterval(() => ticks++, 25);
    try {
      const ended = new Promise(resolve => socket.once("end", resolve));
      socket.end();
      await within(ended, "half-close response");
      assert.doesNotMatch(socket.text, /100 Continue/, socket.text);
      assert.ok(socket.text.startsWith("HTTP/1.1 200 OK\r\n"), socket.text);
      assert.ok(socket.text.endsWith("delayed"), `half-closed response was incomplete: ${socket.text}`);
      assert.ok(ticks >= 5, "event loop keeps processing timers while the read side is closed");
    } finally {
      clearInterval(timer);
    }
  });

  // The FIN probe is an HTTP/1.1 interim response and must not be sent on HTTP/1.0.
  await stage("HTTP/1.0 half-close", async () => {
    let entered;
    const started = new Promise(resolve => { entered = resolve; });
    routes["/http10-half-close"] = async request => {
      const signal = request.signal;
      entered();
      await sleep(100);
      assert.equal(signal.aborted, false);
      return new Response("http10");
    };
    const request = "GET /http10-half-close HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n";
    const socket = await connect(request);
    await started;
    const ended = new Promise(resolve => socket.once("end", resolve));
    socket.end();
    await within(ended, "HTTP/1.0 half-close response");
    assert.doesNotMatch(socket.text, /100 Continue/);
    assert.ok(socket.text.startsWith("HTTP/1.1 200"), socket.text);
    assert.ok(socket.text.endsWith("http10"));
  });

  // Never emit synthetic 100 Continue responses for Expect requests either when probing FIN.
  await stage("Expect request", async () => {
    let entered;
    const started = new Promise(resolve => { entered = resolve; });
    routes["/expect"] = async request => {
      const signal = request.signal;
      const body = await request.text();
      entered();
      await sleep(100);
      assert.equal(signal.aborted, false);
      return new Response("expect:" + body);
    };
    const request =
      "POST /expect HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nExpect: 100-continue\r\nContent-Length: 1\r\n\r\nx";
    const socket = await connect(request);
    await started;
    const ended = new Promise(resolve => socket.once("end", resolve));
    socket.end();
    await within(ended, "Expect response");
    assert.doesNotMatch(socket.text, /100 Continue/, socket.text);
    assert.ok(socket.text.startsWith("HTTP/1.1 200"), socket.text);
    assert.ok(socket.text.endsWith("expect:x"));
  });

  // Unread pipelined bytes must not look like FIN while the client keeps the socket open.
  await stage("open pipelined requests", async () => {
    let firstSignal, secondSignal, firstEntered, releaseFirst;
    const started = new Promise(resolve => { firstEntered = resolve; });
    const gate = new Promise(resolve => { releaseFirst = resolve; });
    let count = 0;
    routes["/open-pipeline"] = async request => {
      const index = ++count;
      if (index === 1) {
        firstSignal = request.signal;
        firstEntered();
        await gate;
        assert.equal(firstSignal.aborted, false);
        return new Response("first", { headers: { connection: "keep-alive" } });
      }
      secondSignal = request.signal;
      await sleep(100);
      assert.equal(secondSignal.aborted, false);
      return new Response("second", { headers: { connection: "close" } });
    };
    const socket = await connect(get("/open-pipeline"));
    await within(started, "first pipelined handler");
    socket.write(get("/open-pipeline"));
    await sleep(150);
    assert.equal(socket.text, "", `unexpected early bytes on open socket: ${socket.text}`);
    assert.equal(firstSignal.aborted, false);
    const ended = new Promise(resolve => socket.once("end", resolve));
    releaseFirst();
    await within(ended, "open pipelined responses");
    assert.equal((socket.text.match(/100 Continue/g) || []).length, 0, socket.text);
    assert.equal((socket.text.match(/HTTP\/1\.1 200/g) || []).length, 2, socket.text);
    assert.ok(socket.text.startsWith("HTTP/1.1 200 OK\r\n"), socket.text);
    assert.ok(socket.text.endsWith("second"), socket.text);
    assert.equal(firstSignal.aborted, false);
    assert.equal(secondSignal.aborted, false);
  });

  // A write-only shutdown after a pipelined request preserves both requests and sends no 100 Continue.
  await stage("pipelined write-only shutdown", async () => {
    let firstSignal, secondSignal, firstEntered, releaseFirst;
    const started = new Promise(resolve => { firstEntered = resolve; });
    const gate = new Promise(resolve => { releaseFirst = resolve; });
    let count = 0;
    routes["/probe-pipeline"] = async request => {
      const index = ++count;
      if (index === 1) {
        firstSignal = request.signal;
        firstEntered();
        await gate;
        assert.equal(firstSignal.aborted, false);
        return new Response("first", { headers: { connection: "keep-alive" } });
      }
      secondSignal = request.signal;
      await sleep(150);
      assert.equal(secondSignal.aborted, false);
      return new Response("second", { headers: { connection: "close" } });
    };
    const socket = await connect(get("/probe-pipeline"));
    await within(started, "first pipelined handler");
    socket.write(get("/probe-pipeline"));
    const ended = new Promise(resolve => socket.once("end", resolve));
    socket.end();
    await sleep(150);
    assert.equal(firstSignal.aborted, false);
    releaseFirst();
    await within(ended, "pipelined write-only shutdown responses");
    assert.equal((socket.text.match(/100 Continue/g) || []).length, 0, socket.text);
    assert.equal((socket.text.match(/HTTP\/1\.1 200/g) || []).length, 2, socket.text);
    assert.ok(socket.text.startsWith("HTTP/1.1 200 OK\r\n"), socket.text);
    assert.ok(socket.text.endsWith("second"), socket.text);
    assert.equal(firstSignal.aborted, false);
    assert.equal(secondSignal.aborted, false);
  });

  // EOF before the declared request body is complete is a truncated request, not a valid
  // half-closed request to dispatch to the handler.
  await stage("half-close during request body", async () => {
    let handled = false;
    routes["/partial-body"] = () => {
      handled = true;
      return new Response("unexpected");
    };
    const socket = await connect(
      "POST /partial-body HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Length: 10\r\n\r\nx",
    );
    const ended = new Promise(resolve => socket.once("end", resolve));
    socket.end();
    await within(ended, "truncated request response");
    assert.match(socket.text, /HTTP\/1\.1 400 Bad Request/);
    assert.equal(handled, false, "handler does not receive an incomplete request");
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
    const socket = await connect(
      "GET /pipelined-disconnect HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive\r\nExpect: 100-continue\r\n\r\n",
    );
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
      const signal = request.signal;
      await within(aborted(signal), "late signal disconnect");
      assert.equal(request.signal.aborted, true);
      assert.equal(request.signal.reason.name, "AbortError");
    });
    const socket = await connect(
      "GET /late-read HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive\r\nExpect: 100-continue\r\n\r\n",
    );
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
    const socket = await connect(
      "GET /stream HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive\r\nExpect: 100-continue\r\n\r\n",
    );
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
    assert.equal(unread.signal.reason.name, "AbortError");
    assert.equal(unread.signal, unread.signal);
    finish();
    await graceful;
  });

  assert.throws(() => Request.prototype.signal, TypeError);
  assert.throws(() => Object.create(Request.prototype).signal, TypeError);
} finally {
  server.stop(true);
}
