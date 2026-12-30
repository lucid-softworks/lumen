{
  const socket = sink(), res = response(), seen = [];
  res.on("socket", (v) => seen.push(v === socket && res.socket === socket));
  assert.equal(res.assignSocket(socket), undefined); assert.deepEqual(seen, [true]);
  assert.equal(res.connection, socket); assert.equal(socket._httpMessage, res); assert.equal(socket.listenerCount("close"), 1);
  assert.equal(await new Promise((r) => res.end("hello", () => r(socket.text.endsWith("hello")))), true);
}
{
  const { res, socket } = assigned(), other = response(), next = sink(), err = { code: "ERR_HTTP_SOCKET_ASSIGNED" };
  assert.throws(() => res.assignSocket(socket), err); assert.throws(() => other.assignSocket(socket), err);
  assert.equal(socket._httpMessage, res); assert.equal(socket.listenerCount("close"), 1); assert.notEqual(other.socket, socket);
  res.assignSocket(next); assert.equal(res.socket, next); res.end("moved"); await settle();
  assert.equal(socket.text, ""); assert.ok(next.text.endsWith("moved"));
}
for (const bad of [null, undefined, {}, 5, "socket"]) {
  const res = response(); assert.throws(() => res.assignSocket(bad), TypeError); assert.ok(res.socket == null);
}
assert.throws(() => response().detachSocket(sink()), { code: "ERR_INTERNAL_ASSERTION" }); assert.throws(() => response().detachSocket(), TypeError);
assert.equal(typeof http.OutgoingMessage.prototype.assignSocket, "undefined"); assert.equal(typeof http.ClientRequest.prototype.assignSocket, "undefined");
for (const [fn, expected, req, evs, raw] of [
  [(r) => r.end("hello"), lenHead(5) + "hello", , ["finish"]],
  [(r) => r.end(), lenHead(0)],
  [(r) => r.end("é"), lenHead(2) + "é"],
  [(r) => r.end("aGk=", "base64"), lenHead(2) + "hi"],
  [(r, e) => { assert.equal(r.write("ab", () => e.push("write")), true); assert.equal(r.headersSent, true); r.write("6364", "hex"); r.end(Buffer.from("ef"), () => e.push("end")); }, STREAMED + chunks("ab", "cd", "ef"), , ["write", "end", "finish"]],
  [(r) => { r.write(""); r.end(); }, STREAMED + "0\r\n\r\n"],
  [(r) => { r.setHeader("Content-Length", 4); r.write("ab"); r.end("cd"); }, head("200 OK", "Content-Length: 4", DATE, KEEP) + "abcd"],
  [(r) => { r.setHeader("Transfer-Encoding", "chunked"); r.end("cd"); }, head("200 OK", CHUNKED, DATE, KEEP) + chunks("cd")],
  [(r) => { r.setHeader("Transfer-Encoding", "notchunked"); r.end("hi"); }, head("200 OK", "Transfer-Encoding: notchunked", DATE, KEEP) + "hi"],
  [(r) => { r.setHeader("Transfer-Encoding", "gzip, chunked"); r.end("hi"); }, head("200 OK", "Transfer-Encoding: gzip, chunked", DATE, KEEP) + chunks("hi")],
  [(r) => { r.setHeader("Transfer-Encoding", "chunked ;x=1"); r.end("hi"); }, head("200 OK", "Transfer-Encoding: chunked ;x=1", DATE, KEEP) + chunks("hi")],
  [(r) => { r.setHeader("Connection", "close"); r.end("cd"); }, head("200 OK", "Connection: close", DATE, "Content-Length: 2") + "cd"],
  [(r) => { r.sendDate = false; r.end(); }, head("200 OK", KEEP, "Content-Length: 0"), , , true],
  [(r) => { r.setHeader("Content-Length", 4); r.write(new Uint8Array([97, 98])); r.end(new Uint8Array([99, 100])); }, head("200 OK", "Content-Length: 4", DATE, KEEP) + "abcd"],
  [(r) => { r.shouldKeepAlive = false; r.end("x"); }, head("200 OK", DATE, "Connection: close", "Content-Length: 1") + "x"],
  [(r) => { r.setHeader("Trailer", "x-sum"); r.end("x"); }, head("200 OK", "Trailer: x-sum", DATE, KEEP, CHUNKED) + chunks("x")],
  [(r) => { r.write("ab"); r.end("cd"); }, head("200 OK", DATE, KEEP), { method: "HEAD" }, ["finish"]],
  [(r) => { r.statusCode = 204; r.end("cd"); }, head("204 No Content", DATE, KEEP)],
  [(r) => { r.statusCode = 304; r.end("cd"); }, head("304 Not Modified", DATE, KEEP)],
  [(r) => { r.write("ab"); r.end("cd"); }, head("200 OK", DATE, "Connection: close") + "abcd", { httpVersionMinor: 0 }],
  [(r, e) => { r.end("a"); r.end(() => e.push("again")); }, lenHead(1) + "a"],
]) {
  const { res, socket, events } = assigned(req); fn(res, events); await settle();
  assert.equal(raw ? socket.text : wire(socket), expected); if (evs) assert.deepEqual(events, evs);
}
for (const [s1, mid, s2, end] of [
  [(r) => r.write(new Uint8Array([65, 66])), STREAMED + "2\r\nAB\r\n", (r) => r.end(), STREAMED + chunks("AB")],
  [(r) => { r.flushHeaders(); r.flushHeaders(); }, STREAMED, (r) => r.end("x"), STREAMED + chunks("x")],
]) {
  const { res, socket, events } = assigned(); s1(res); await settle();
  assert.equal(wire(socket), mid); assert.deepEqual(events, []); s2(res); await settle(); assert.equal(wire(socket), end);
}
{
  const { res, socket, events } = assigned(), next = sink();
  res.write("a"); await settle(); res.detachSocket(socket);
  assert.equal(res.socket, null); assert.equal(socket._httpMessage, null); assert.equal(socket.listenerCount("close"), 0);
  res.write("b"); res.end("c", () => events.push("end")); await settle();
  assert.equal(wire(socket), STREAMED + "1\r\na\r\n"); assert.deepEqual(events, []);
  res.assignSocket(next); await settle(); assert.equal(next.text, "1\r\nb\r\n1\r\nc\r\n0\r\n\r\n");
  assert.deepEqual(events, ["end", "finish"]); response().assignSocket(socket);
}
for (const [act, destroyed, evs] of [
  [(r, s) => s.destroy(), true, ["close"]],
  [(r, s) => { r.detachSocket(s); s.destroy(); }, false, []],
  [(r, s) => { let n = 0, d = s.destroy; s.destroy = function (e) { n++; return d.call(this, e); }; assert.equal(r.destroy(), r); r.destroy(); assert.equal(n, 1); }, true, ["close"]],
  [(r, s, e) => { s.destroy(); r.write("a", () => e.push("w")); r.end("b", () => e.push("e")); }, true, ["close"]],
  [(r, s) => { s.emit("close"); r.detachSocket(s); r.destroy(); }, true, ["close"]],
  [(r, s) => { s.emit("close"); const n = sink(); r.assignSocket(n); n.emit("close"); }, true, ["close"]],
  [(r, s) => { s.emit("close"); r.destroy(); }, true, ["close"]],
  [(r, s) => { r.detachSocket(s); r.destroy(); r.destroy(); }, true, ["close"]],
]) {
  const { res, socket, events } = assigned(); act(res, socket, events); await settle();
  assert.equal(Boolean(res.destroyed), destroyed); assert.deepEqual(events, evs); assert.equal(socket.text, "");
}
{
  const res = response(), events = [], errors = [], socket = new Writable({ write(_, __, cb) { cb(new Error("broken")); } });
  socket.on("error", (e) => errors.push(e.message)); res.on("finish", () => events.push("finish"));
  res.assignSocket(socket); res.end("a"); await settle();
  assert.deepEqual(errors, ["broken"]); assert.ok(!events.includes("finish"));
}
for (const [call, code] of [
  [(r) => r.write({}), "ERR_INVALID_ARG_TYPE"], [(r) => r.end({}), "ERR_INVALID_ARG_TYPE"],
  [(r) => r.write(null), "ERR_STREAM_NULL_VALUES"], [(r) => r.write(new Uint16Array([1])), "ERR_INVALID_ARG_TYPE"], [(r) => r.end(new Uint16Array([1])), "ERR_INVALID_ARG_TYPE"],
]) {
  const { res, socket } = assigned(); assert.throws(() => call(res), { name: "TypeError", code });
  assert.equal(res.headersSent, false); await settle(); assert.equal(socket.text, "");
  res.setHeader("x-ok", "1"); res.end("ok"); await settle(); assert.equal(wire(socket), head("200 OK", "x-ok: 1", DATE, KEEP, "Content-Length: 2") + "ok");
}
async function deliver(asyncMode, before, after = () => {}, req) {
  const res = response(req), socket = sink(); before(res); if (asyncMode) await settle();
  res.assignSocket(socket); after(res); await settle(); return wire(socket);
}
const created = head("201 Created", DATE, KEEP, CHUNKED) + "0\r\n\r\n", end = (r) => r.end();
for (const asyncMode of [true, false]) for (const [before, after, expected, req] of [
  [(r) => r.end("pre"), , lenHead(3) + "pre"],
  [(r) => r.write("q"), , STREAMED + "1\r\nq\r\n"],
  [(r) => r.write("q"), end, STREAMED + chunks("q")],
  [(r) => { r.write("q"); r.end("r"); }, , STREAMED + chunks("q", "r")],
  [(r) => r.flushHeaders(), , STREAMED],
  [(r) => r.writeHead(202), , ""],
  [(r) => r.writeHead(202), (r) => r.end("s"), head("202 Accepted", DATE, KEEP, CHUNKED) + chunks("s")],
  [(r) => r.end("pre"), , head("200 OK", DATE, KEEP), { method: "HEAD" }],
  [(r) => { r.writeHead(201); r.statusCode = 202; }, end, created],
  [(r) => { r.writeHead(201); r.statusMessage = "Changed"; }, end, created],
  [(r) => { r.writeHead(201); r.sendDate = false; }, end, created],
  [(r) => { r.writeHead(201); r.shouldKeepAlive = false; }, end, created],
  [(r) => { const c = ["a=1"]; r.setHeader("set-cookie", c); r.writeHead(201); c.push("b=2"); }, end, head("201 Created", "set-cookie: a=1", DATE, KEEP, CHUNKED) + "0\r\n\r\n"],
  [(r) => { r.writeHead(204); r.statusCode = 200; }, (r) => r.end("body"), head("204 No Content", DATE, KEEP)],
  [(r) => { r.write("q"); r.statusCode = 202; }, end, STREAMED + chunks("q")],
  [(r) => { r.cork(); r.write("q"); r.statusCode = 202; }, end, STREAMED + chunks("q")],
  [(r) => { r.end("q"); r.statusCode = 202; }, , lenHead(1) + "q"],
  [(r) => { r.end(); r.statusCode = 202; }, , lenHead(0)],
]) assert.equal(await deliver(asyncMode, before, after, req), expected);
{ const res = response(); res.writeHead(201); assert.match(res._header, /^HTTP\/1\.1 201 Created\r\n/); assert.throws(() => res.writeHead(202), { code: "ERR_HTTP_HEADERS_SENT" }); }
for (const [send, check] of [
  [(r) => r.end("x"), (s, e) => { assert.equal(wire(s), lenHead(1) + "x"); assert.ok(e.includes("finish")); }],
  [(r) => r.write("x"), (s) => assert.ok(s.text.startsWith("HTTP/1.1 200 OK"))],
  [(r) => r.flushHeaders(), (s) => assert.ok(s.text.startsWith("HTTP/1.1 200 OK"))],
]) { const { res, socket, events } = assigned(); send(res); socket.end(); await settle(); check(socket, events); }
{
  const { res, socket } = assigned(), next = sink();
  res.write("a"); res.detachSocket(socket); res.assignSocket(next); res.end("b"); await settle();
  assert.equal(wire(socket), STREAMED + "1\r\na\r\n"); assert.equal(next.text, "1\r\nb\r\n0\r\n\r\n");
}
for (const [prep, asyncMode, after, body] of [
  [(r) => { r.write("a"); r.on("socket", () => r.write("c")); }, true, (r) => r.end("d"), chunks("a", "c", "d")],
  [(r) => r.write("a"), false, (r) => { r.write("b"); r.end("c"); }, chunks("a", "b", "c")],
  [(r) => { r.cork(); r.write("a"); }, false, (r, s) => { r.end("b"); s.end(); }, chunks("a", "b")],
]) {
  const res = response(), socket = sink(); prep(res); if (asyncMode) await settle();
  res.assignSocket(socket); after(res, socket); await settle(); assert.equal(wire(socket), STREAMED + body);
}
{
  const res = response(), socket = new Writable({ highWaterMark: 8, write(_, __, cb) { setImmediate(cb); } });
  res.assignSocket(socket); assert.equal(res.write("x".repeat(64)), false);
  const done = new Promise((r) => res.once("finish", r)); res.end(); assert.equal(res.finished, true); await done;
}
for (const [prep, req] of [[(r) => r.setHeader("content-length", 4)], [() => {}, { httpVersionMinor: 0 }]]) {
  const { res, socket } = assigned(req, 5), seen = [];
  prep(res); res.write("abcd"); res.on("finish", () => seen.push(socket.text.endsWith("abcd")));
  await new Promise((r) => res.end(() => { seen.push(socket.text.endsWith("abcd")); r(); }));
  await settle(); assert.deepEqual(seen, [true, true]);
}
for (const [prep, after, expected, evs] of [
  [(r) => r.write("a"), (r, e) => r.end("b", () => e.push("end")), STREAMED + chunks("a", "b"), ["end", "finish"]],
  [(r) => { r.write("a"); r.write("c"); }, (r, e) => r.end("b", () => e.push("end")), STREAMED + chunks("a", "c", "b"), ["end", "finish"]],
  [(r, e) => r.end("a", () => e.push("end")), () => {}, lenHead(1) + "a"],
]) {
  const res = response(), socket = sink(5), events = []; res.on("finish", () => events.push("finish"));
  prep(res, events); res.assignSocket(socket); after(res, events); socket.end(); await settle(100);
  assert.equal(wire(socket), expected); if (evs) assert.deepEqual(events, evs);
}
{
  const res = response(), socket = sink(5), order = [];
  res.write("a", () => order.push(["a", socket.text.endsWith("1\r\na\r\n")])); res.assignSocket(socket);
  res.write("b", () => order.push(["b", socket.text.endsWith("1\r\nb\r\n")]));
  await settle(50); assert.deepEqual(order, [["a", true], ["b", true]]); res.end();
}
{
  const res = response({ method: "HEAD" }), socket = sink(), events = [];
  res.write("a", () => events.push("write")); res.assignSocket(socket); await settle();
  assert.equal(socket.text, ""); assert.deepEqual(events, ["write"]);
  res.end(); await settle(); assert.equal(wire(socket), head("200 OK", DATE, KEEP));
}
// The chunk terminator carries the addTrailers() block as of end(), with the socket assigned first,
// between the calls, or after end() (at once or later).
const sum = (r, v = "2") => r.addTrailers({ "X-Sum": v }), hi = (r) => { r.write("hi"); sum(r); };
const tail = (block = "X-Sum: 2\r\n") => `2\r\nhi\r\n0\r\n${block}\r\n`, NAMED = head("200 OK", "Trailer: X-Sum", DATE, KEEP, CHUNKED);
for (const [before, finish, expected, req] of [
  [(r) => { r.setHeader("Trailer", "X-Sum"); hi(r); }, end, NAMED + tail()],
  [(r) => r.setHeader("Trailer", "X-Sum"), (r) => { sum(r); r.end("hi"); }, NAMED + tail()],
  [(r) => { r.write("hi"); r.addTrailers([["X-A", "1"], ["X-B", ["2", "3"]]]); }, end, STREAMED + tail("X-A: 1\r\nX-B: 2\r\nX-B: 3\r\n")],
  [hi, (r) => { r.end(); sum(r, "9"); }, STREAMED + tail()],
  [(r) => r.write("hi"), (r) => { r.end(); sum(r); }, STREAMED + tail("")],
  [(r) => { hi(r); r.addTrailers({}); }, end, STREAMED + tail("")],
  [(r) => { r.write("hi"); assert.throws(() => r.addTrailers({ "X-Ok": "1", "X-Bad": "a\r\nX-Injected: 1" }), { code: "ERR_INVALID_CHAR" }); }, end, STREAMED + tail("X-Ok: 1\r\n")],
  [(r) => { r.setHeader("Content-Length", 2); hi(r); }, end, head("200 OK", "Content-Length: 2", DATE, KEEP) + "hi"],
  [sum, (r) => r.end("hi"), lenHead(2) + "hi"],
  [hi, end, head("200 OK", DATE, "Connection: close") + "hi", { httpVersionMinor: 0 }],
  [hi, end, head("200 OK", DATE, KEEP), { method: "HEAD" }],
  [(r) => { r.statusCode = 204; hi(r); }, end, head("204 No Content", DATE, KEEP)],
]) for (const assignAt of [0, 1, 2, 3]) {
  const res = response(req), socket = sink();
  if (assignAt === 0) res.assignSocket(socket);
  before(res); if (assignAt === 1) res.assignSocket(socket);
  finish(res); if (assignAt === 3) await settle(); if (assignAt > 1) res.assignSocket(socket);
  await settle(); assert.equal(wire(socket), expected, `assignSocket at ${assignAt}`);
}
{
  const { res, socket } = assigned(), next = sink();
  res.write("a"); await settle(); res.detachSocket(socket); sum(res); res.end(); sum(res, "9"); res.assignSocket(next); await settle();
  assert.equal(next.text, "0\r\nX-Sum: 2\r\n\r\n");
}
// Trailer values are written as latin1, one byte per character.
{
  const { res, socket } = assigned(), got = [];
  socket._write = (c, _, cb) => { got.push(c); cb(); };
  res.write("hi"); res.addTrailers({ "X-A": "é" }); res.end(); await settle();
  assert.ok(Buffer.concat(got).toString("latin1").endsWith("0\r\nX-A: é\r\n\r\n"));
}
