// The reproduction from the issue.
{
  const socket = sink(), res = response();
  res.assignSocket(socket);
  const complete = await new Promise((resolve) => res.end("hello", () => resolve(socket.text.endsWith("hello"))));
  assert.equal(complete, true);
}
// Assignment links both sides and announces the socket.
{
  const res = response(), socket = sink(), seen = [];
  res.on("socket", (value) => seen.push(value === socket && res.socket === socket));
  assert.equal(res.assignSocket(socket), undefined);
  assert.deepEqual(seen, [true]);
  assert.equal(res.socket, socket);
  assert.equal(res.connection, socket);
  assert.equal(socket._httpMessage, res);
  assert.equal(socket.listenerCount("close"), 1);
}
// A second assignment of a claimed socket is refused and changes nothing.
{
  const { res, socket } = assigned();
  const claimed = { code: "ERR_HTTP_SOCKET_ASSIGNED" };
  assert.throws(() => res.assignSocket(socket), claimed);
  const other = response();
  assert.throws(() => other.assignSocket(socket), claimed);
  assert.equal(socket._httpMessage, res);
  assert.equal(socket.listenerCount("close"), 1);
  assert.notEqual(other.socket, socket);
  // A free socket moves the response, as in Node.
  const next = sink();
  res.assignSocket(next);
  assert.equal(res.socket, next);
  res.end("moved");
  await settle();
  assert.equal(socket.text, "");
  assert.ok(next.text.endsWith("moved"));
}
// Invalid sockets.
for (const value of [null, undefined, {}, 5, "socket"]) {
  const res = response();
  assert.throws(() => res.assignSocket(value), TypeError, String(value));
  assert.ok(res.socket == null); // Node: null
}
// detachSocket needs the socket that holds this response.
assert.throws(() => response().detachSocket(sink()), { code: "ERR_INTERNAL_ASSERTION" });
assert.throws(() => response().detachSocket(), TypeError);
// Node has these methods on ServerResponse only.
assert.equal(typeof http.OutgoingMessage.prototype.assignSocket, "undefined");
assert.equal(typeof http.ClientRequest.prototype.assignSocket, "undefined");
