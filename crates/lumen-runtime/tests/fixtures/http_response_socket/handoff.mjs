// write() and end() give their bytes to the socket before returning.
const streamed = head("200 OK", DATE, KEEP, CHUNKED);
{
  const { res, socket, events } = assigned();
  res.end("x");
  socket.end(); // nothing written after this would be sent
  await settle();
  assert.equal(wire(socket), head("200 OK", DATE, KEEP, "Content-Length: 1") + "x");
  assert.ok(events.includes("finish"));
}
for (const send of [(res) => res.write("x"), (res) => res.flushHeaders()]) {
  const { res, socket } = assigned();
  send(res);
  socket.end();
  await settle();
  assert.ok(socket.text.startsWith("HTTP/1.1 200 OK"));
}
{
  const { res, socket } = assigned();
  res.write("a");
  res.detachSocket(socket);
  const next = sink();
  res.assignSocket(next);
  res.end("b");
  await settle();
  assert.equal(wire(socket), streamed + "1\r\na\r\n");
  assert.equal(next.text, "1\r\nb\r\n0\r\n\r\n");
}
// Output from before the socket stays ahead, including what a 'socket' listener writes.
{
  const res = response(), socket = sink();
  res.write("a");
  res.on("socket", () => res.write("c"));
  await settle();
  res.assignSocket(socket);
  res.end("d");
  await settle();
  assert.equal(wire(socket), streamed + "1\r\na\r\n1\r\nc\r\n1\r\nd\r\n0\r\n\r\n");
}
{
  const res = response(), socket = sink();
  res.write("a");
  res.assignSocket(socket);
  res.write("b");
  res.end("c");
  await settle();
  assert.equal(wire(socket), streamed + "1\r\na\r\n1\r\nb\r\n1\r\nc\r\n0\r\n\r\n");
}
// write() reports the socket's backpressure.
{
  const res = response();
  const socket = new Writable({ highWaterMark: 8, write(chunk, encoding, callback) { setImmediate(callback); } });
  res.assignSocket(socket);
  assert.equal(res.write("x".repeat(64)), false);
  const finished = new Promise((resolve) => res.once("finish", resolve));
  res.end();
  assert.equal(res.finished, true);
  await finished;
}
// A socket that completes its writes later.
function slow() {
  const socket = new Writable({
    write(chunk, encoding, callback) { setTimeout(() => { socket.text += chunk; callback(); }, 5); },
  });
  socket.text = "";
  return socket;
}
// 'finish' waits for the socket even when end() itself has no bytes to send.
for (const [prepare, request] of [
  [(res) => res.setHeader("content-length", 4)],
  [() => {}, { httpVersionMinor: 0 }],
]) {
  const res = response(request), socket = slow(), seen = [];
  res.assignSocket(socket);
  prepare(res);
  res.write("abcd");
  res.on("finish", () => seen.push(socket.text.endsWith("abcd")));
  await new Promise((resolve) => res.end(() => { seen.push(socket.text.endsWith("abcd")); resolve(); }));
  await settle();
  assert.deepEqual(seen, [true, true]);
}
// Writes still queued at assignSocket() are handed over by it, so the socket can be ended next.
for (const [prepare, body] of [
  [(res) => { res.write("a"); }, "1\r\na\r\n1\r\nb\r\n0\r\n\r\n"],
  [(res) => { res.write("a"); res.write("c"); }, "1\r\na\r\n1\r\nc\r\n1\r\nb\r\n0\r\n\r\n"],
]) {
  const res = response(), socket = slow(), events = [];
  prepare(res);
  res.on("finish", () => events.push("finish"));
  res.assignSocket(socket);
  res.end("b", () => events.push("end"));
  socket.end();
  await new Promise((resolve) => setTimeout(resolve, 100));
  assert.equal(wire(socket), streamed + body);
  assert.deepEqual(events, ["end", "finish"]);
}
{
  const res = response(), socket = slow(), events = [];
  res.on("finish", () => events.push("finish"));
  res.end("a", () => events.push("end"));
  res.assignSocket(socket);
  socket.end();
  await new Promise((resolve) => setTimeout(resolve, 100));
  assert.equal(wire(socket), head("200 OK", DATE, KEEP, "Content-Length: 1") + "a");
  assert.ok(socket.text.endsWith("a"));
}
// Their callbacks run in order, once the socket has taken the bytes.
{
  const res = response(), socket = slow(), order = [];
  res.write("a", () => order.push(["a", socket.text.endsWith("1\r\na\r\n")]));
  res.assignSocket(socket);
  res.write("b", () => order.push(["b", socket.text.endsWith("1\r\nb\r\n")]));
  await new Promise((resolve) => setTimeout(resolve, 50));
  assert.deepEqual(order, [["a", true], ["b", true]]);
  res.end();
}
// A queued write on a bodiless response sends nothing until end().
{
  const res = response({ method: "HEAD" }), socket = sink(), events = [];
  res.write("a", () => events.push("write"));
  res.assignSocket(socket);
  await settle();
  assert.equal(socket.text, "");
  assert.deepEqual(events, ["write"]);
  res.end();
  await settle();
  assert.equal(wire(socket), head("200 OK", DATE, KEEP));
}
