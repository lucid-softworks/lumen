// writeHead() fixes the head, and `_header` holds it (light-my-request reads it there).
{
  const { res, socket } = assigned();
  res.writeHead(201, "Made", { "X-B": ["1", "2"] });
  const block = res._header;
  assert.match(block, /^HTTP\/1\.1 201 Made\r\nX-B: 1\r\nX-B: 2\r\n/);
  assert.match(block, /\r\nDate: [^\r]*\r\n/);
  assert.match(block, /\r\nTransfer-Encoding: chunked\r\n\r\n$/);
  res.statusCode = 500;
  assert.throws(() => res.writeHead(200), { code: "ERR_HTTP_HEADERS_SENT" });
  assert.throws(() => res.setHeader("a", "b"));
  res.end("z");
  await settle();
  assert.equal(socket.text, block + "1\r\nz\r\n0\r\n\r\n");
}
// write() and end() call an overridden writeHead() before they return.
for (const send of [(res) => res.write("a"), (res) => res.end("a")]) {
  const { res } = assigned(), calls = [], original = res.writeHead;
  res.writeHead = function (...args) {
    const result = original.apply(this, args);
    calls.push(typeof this._header);
    return result;
  };
  send(res);
  assert.deepEqual(calls, ["string"]);
}
// Nothing that could split the response reaches the socket.
for (const [prepare, code] of [
  [(res) => { res.statusMessage = "OK\r\nX-Injected: 1"; }, "ERR_INVALID_CHAR"],
  [(res) => { res.statusCode = 99; }, "ERR_HTTP_INVALID_STATUS_CODE"],
  [(res) => { res.statusCode = "200\r\nX-Injected: 1"; }, "ERR_HTTP_INVALID_STATUS_CODE"],
]) {
  for (const send of [(res) => res.write("a"), (res) => res.end(), (res) => res.writeHead(res.statusCode)]) {
    const { res, socket } = assigned();
    prepare(res);
    // "200\r\n..." coerces to 0 in both runtimes.
    assert.throws(() => send(res), { code });
    await settle();
    assert.equal(socket.text, "");
  }
}
