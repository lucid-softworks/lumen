// Output produced before assignSocket() is delivered by it.
const streamed = head("200 OK", DATE, KEEP, CHUNKED);
async function late(before, after = () => {}, request) {
  const res = response(request), socket = sink();
  before(res);
  await settle();
  res.assignSocket(socket);
  after(res);
  await settle();
  return wire(socket);
}
const sync = async (before, after = () => {}) => {
  const res = response(), socket = sink();
  before(res);
  res.assignSocket(socket);
  after(res);
  await settle();
  return wire(socket);
};

for (const deliver of [late, sync]) {
  assert.equal(await deliver((res) => res.end("pre")), head("200 OK", DATE, KEEP, "Content-Length: 3") + "pre");
  assert.equal(await deliver((res) => res.write("q")), streamed + "1\r\nq\r\n");
  assert.equal(await deliver((res) => { res.write("q"); res.end("r"); }), streamed + "1\r\nq\r\n1\r\nr\r\n0\r\n\r\n");
  assert.equal(await deliver((res) => res.flushHeaders()), streamed);
  // Node does not send a head until there is something to send.
  assert.equal(await deliver((res) => res.writeHead(202)), "");
}
assert.equal(await late((res) => res.write("q"), (res) => res.end()), streamed + "1\r\nq\r\n0\r\n\r\n");
assert.equal(
  await late((res) => res.writeHead(202), (res) => res.end("s")),
  head("202 Accepted", DATE, KEEP, CHUNKED) + "1\r\ns\r\n0\r\n\r\n",
);
assert.equal(await late((res) => res.end("pre"), undefined, { method: "HEAD" }), head("200 OK", DATE, KEEP));
// Without a socket, writeHead(), write() and end() still fix the head.
for (const deliver of [late, sync]) {
  const end = (res) => res.end();
  const created = head("201 Created", DATE, KEEP, CHUNKED) + "0\r\n\r\n";
  for (const change of [
    (res) => { res.statusCode = 202; },
    (res) => { res.statusMessage = "Changed"; },
    (res) => { res.sendDate = false; },
    (res) => { res.shouldKeepAlive = false; },
  ]) assert.equal(await deliver((res) => { res.writeHead(201); change(res); }, end), created);
  const cookies = ["a=1"];
  assert.equal(
    await deliver((res) => { res.setHeader("set-cookie", cookies); res.writeHead(201); cookies.push("b=2"); }, end),
    head("201 Created", "set-cookie: a=1", DATE, KEEP, CHUNKED) + "0\r\n\r\n",
  );
  cookies.pop();
  assert.equal(
    await deliver((res) => { res.writeHead(204); res.statusCode = 200; }, (res) => res.end("body")),
    head("204 No Content", DATE, KEEP),
  );
  for (const send of [(res) => res.write("q"), (res) => { res.cork(); res.write("q"); }]) {
    assert.equal(
      await deliver((res) => { send(res); res.statusCode = 202; }, end),
      streamed + "1\r\nq\r\n0\r\n\r\n",
    );
  }
  assert.equal(
    await deliver((res) => { res.end("q"); res.statusCode = 202; }),
    head("200 OK", DATE, KEEP, "Content-Length: 1") + "q",
  );
  assert.equal(
    await deliver((res) => { res.end(); res.statusCode = 202; }),
    head("200 OK", DATE, KEEP, "Content-Length: 0"),
  );
}
{
  const res = response();
  res.writeHead(201);
  assert.match(res._header, /^HTTP\/1\.1 201 Created\r\n/);
  assert.throws(() => res.writeHead(202), { code: "ERR_HTTP_HEADERS_SENT" });
}
