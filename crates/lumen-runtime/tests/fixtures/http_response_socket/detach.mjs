// A detached response holds its output until it gets another socket.
{
  const { res, socket, events } = assigned();
  res.write("a");
  await settle();
  res.detachSocket(socket);
  assert.equal(res.socket, null);
  assert.equal(socket._httpMessage, null);
  assert.equal(socket.listenerCount("close"), 0);
  res.write("b");
  res.end("c", () => events.push("end"));
  await settle();
  assert.equal(wire(socket), head("200 OK", DATE, KEEP, CHUNKED) + "1\r\na\r\n");
  assert.deepEqual(events, []);
  // The head went to the first socket and is not repeated.
  const next = sink();
  res.assignSocket(next);
  await settle();
  assert.equal(next.text, "1\r\nb\r\n1\r\nc\r\n0\r\n\r\n");
  assert.deepEqual(events, ["end", "finish"]);
  // The detached socket is free again.
  response().assignSocket(socket);
}
// Closing the socket closes its response.
{
  const { res, socket, events } = assigned();
  socket.destroy();
  await settle();
  assert.equal(res.destroyed, true);
  assert.deepEqual(events, ["close"]);
}
// A detached socket no longer does.
{
  const { res, socket, events } = assigned();
  res.detachSocket(socket);
  socket.destroy();
  await settle();
  assert.notEqual(res.destroyed, true);
  assert.deepEqual(events, []);
}
// destroy() destroys the socket, and repeats are ignored.
{
  const { res, events } = assigned();
  let destroyed = 0;
  const destroy = res.socket.destroy;
  res.socket.destroy = function (error) { destroyed++; return destroy.call(this, error); };
  assert.equal(res.destroy(), res);
  res.destroy();
  await settle();
  assert.equal(destroyed, 1);
  assert.equal(res.destroyed, true);
  assert.deepEqual(events, ["close"]);
}
// A closed socket receives nothing and never completes the response.
{
  const { res, socket, events } = assigned();
  socket.destroy();
  res.write("a", () => events.push("write"));
  res.end("b", () => events.push("end"));
  await settle();
  assert.equal(socket.text, "");
  assert.deepEqual(events, ["close"]);
}
// Nor does a socket whose write fails.
{
  const res = response(), events = [];
  const socket = new Writable({ write(chunk, encoding, callback) { callback(new Error("broken")); } });
  const errors = [];
  socket.on("error", (error) => errors.push(error.message));
  res.on("finish", () => events.push("finish"));
  res.on("error", () => events.push("error"));
  res.assignSocket(socket);
  res.end("a");
  await settle();
  assert.deepEqual(errors, ["broken"]);
  assert.ok(!events.includes("finish"));
}
// 'close' is emitted once, however the response gets there.
for (const after of [
  (res, socket) => { res.detachSocket(socket); res.destroy(); },
  (res) => { const next = sink(); res.assignSocket(next); next.emit("close"); },
  (res) => { res.destroy(); },
]) {
  const { res, socket, events } = assigned();
  socket.emit("close");
  after(res, socket);
  await settle();
  assert.deepEqual(events, ["close"]);
}
{
  const { res, socket, events } = assigned();
  res.detachSocket(socket);
  res.destroy();
  res.destroy();
  await settle();
  assert.equal(res.destroyed, true);
  assert.deepEqual(events, ["close"]);
}
