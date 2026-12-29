// writeHead() fixes _header and blocks late mutations.
{
  const { res, socket } = assigned();
  res.writeHead(201, "Made", { "X-B": ["1", "2"] });
  const block = res._header;
  assert.match(block, /^HTTP\/1\.1 201 Made\r\nX-B: 1\r\nX-B: 2\r\nDate: [^\r]*\r\nConnection: keep-alive\r\nTransfer-Encoding: chunked\r\n\r\n$/);
  res.statusCode = 500;
  assert.throws(() => res.writeHead(200), { code: "ERR_HTTP_HEADERS_SENT" });
  assert.throws(() => res.setHeader("a", "b"));
  res.end("z"); await settle(); assert.equal(socket.text, block + "1\r\nz\r\n0\r\n\r\n");
}
// write() and end() call an overridden writeHead() before returning.
for (const send of [(r) => r.write("a"), (r) => r.end("a")]) {
  const { res } = assigned(), calls = [], orig = res.writeHead;
  res.writeHead = function (...a) { const out = orig.apply(this, a); calls.push(typeof this._header); return out; };
  send(res); assert.deepEqual(calls, ["string"]);
}
// Invalid statusMessage / statusCode never reach the socket.
for (const [prep, code] of [
  [(r) => { r.statusMessage = "OK\r\nX-Injected: 1"; }, "ERR_INVALID_CHAR"],
  [(r) => { r.statusCode = 99; }, "ERR_HTTP_INVALID_STATUS_CODE"],
  [(r) => { r.statusCode = "200\r\nX-Injected: 1"; }, "ERR_HTTP_INVALID_STATUS_CODE"],
]) for (const send of [(r) => r.write("a"), (r) => r.end(), (r) => r.writeHead(r.statusCode)]) {
  const { res, socket } = assigned(); prep(res);
  assert.throws(() => send(res), { code }); await settle(); assert.equal(socket.text, "");
}
// statusMessage is converted once: the checked text is the written text.
let calls = 0, once = assigned();
once.res.statusMessage = { toString: () => (calls++ ? "Second" : "First") };
once.res.writeHead(200); assert.equal(calls, 1);
once.res.end(); await settle(); assert.match(once.socket.text, /^HTTP\/1\.1 200 First\r\n/);
// Mutating a header array after setHeader() cannot inject onto the socket (#1524 snapshot).
const mut = assigned(), cookies = ["a=1"];
mut.res.setHeader("set-cookie", cookies); cookies.push("b=2\r\nX-Injected: 1");
mut.res.end(); await settle(); assert.equal(wire(mut.socket), head("200 OK", "set-cookie: a=1", DATE, KEEP, "Content-Length: 0"));
