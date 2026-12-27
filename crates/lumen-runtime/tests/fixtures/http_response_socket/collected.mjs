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
const sync = async (before) => {
  const res = response(), socket = sink();
  before(res);
  res.assignSocket(socket);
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
