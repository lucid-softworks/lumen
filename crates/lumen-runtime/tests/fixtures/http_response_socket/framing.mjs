async function run(body, request) {
  const exchange = assigned(request);
  body(exchange.res, exchange.events);
  await settle();
  return exchange;
}
const chunks = (...parts) => parts.map((p) => `${p.length.toString(16)}\r\n${p}\r\n`).join("") + "0\r\n\r\n";
const length = (n) => head("200 OK", DATE, KEEP, `Content-Length: ${n}`);
const streamed = head("200 OK", DATE, KEEP, CHUNKED);

let x = await run((res) => res.end("hello"));
assert.equal(wire(x.socket), length(5) + "hello");
assert.deepEqual(x.events, ["finish"]);
assert.equal(x.res.headersSent, true);

x = await run((res) => res.end());
assert.equal(wire(x.socket), length(0));

// Byte length, not string length.
x = await run((res) => res.end("é"));
assert.equal(wire(x.socket), length(2) + "é");
x = await run((res) => res.end("aGk=", "base64"));
assert.equal(wire(x.socket), length(2) + "hi");

x = await run((res, events) => {
  assert.equal(res.write("ab", () => events.push("write")), true);
  assert.equal(res.headersSent, true);
  res.write("6364", "hex");
  res.end(Buffer.from("ef"), () => events.push("end"));
});
assert.equal(wire(x.socket), streamed + chunks("ab", "cd", "ef"));
assert.deepEqual(x.events, ["write", "end", "finish"]);

// write() reaches the socket before end().
x = await run((res) => res.write(new Uint8Array([65, 66])));
assert.equal(wire(x.socket), streamed + "2\r\nAB\r\n");
assert.deepEqual(x.events, []);
x.res.end();
await settle();
assert.equal(wire(x.socket), streamed + chunks("AB"));

x = await run((res) => { res.write(""); res.end(); });
assert.equal(wire(x.socket), streamed + "0\r\n\r\n");

// flushHeaders() sends the head alone, and once.
x = await run((res) => { res.flushHeaders(); res.flushHeaders(); });
assert.equal(wire(x.socket), streamed);
x.res.end("x");
await settle();
assert.equal(wire(x.socket), streamed + chunks("x"));

// Framing headers chosen by the caller.
x = await run((res) => { res.setHeader("Content-Length", 4); res.write("ab"); res.end("cd"); });
assert.equal(wire(x.socket), head("200 OK", "Content-Length: 4", DATE, KEEP) + "abcd");
x = await run((res) => { res.setHeader("Transfer-Encoding", "chunked"); res.end("cd"); });
assert.equal(wire(x.socket), head("200 OK", CHUNKED, DATE, KEEP) + chunks("cd"));
x = await run((res) => { res.setHeader("Connection", "close"); res.end("cd"); });
assert.equal(wire(x.socket), head("200 OK", "Connection: close", DATE, "Content-Length: 2") + "cd");
x = await run((res) => { res.sendDate = false; res.end(); });
assert.equal(x.socket.text, head("200 OK", KEEP, "Content-Length: 0"));

x = await run((res) => {
  res.setHeader("Content-Length", 4);
  res.write(new Uint8Array([97, 98]));
  res.end(new Uint8Array([99, 100]));
});
assert.equal(wire(x.socket), head("200 OK", "Content-Length: 4", DATE, KEEP) + "abcd");

x = await run((res) => { res.shouldKeepAlive = false; res.end("x"); });
assert.equal(wire(x.socket), head("200 OK", DATE, "Connection: close", "Content-Length: 1") + "x");
// A Trailer header needs chunked framing.
x = await run((res) => { res.setHeader("Trailer", "x-sum"); res.end("x"); });
assert.equal(wire(x.socket), head("200 OK", "Trailer: x-sum", DATE, KEEP, CHUNKED) + chunks("x"));

// Responses that carry no body.
x = await run((res) => { res.write("ab"); res.end("cd"); }, { method: "HEAD" });
assert.equal(wire(x.socket), head("200 OK", DATE, KEEP));
assert.deepEqual(x.events, ["finish"]);
for (const [status, reason] of [[204, "No Content"], [304, "Not Modified"]]) {
  x = await run((res) => { res.statusCode = status; res.end("cd"); });
  assert.equal(wire(x.socket), head(`${status} ${reason}`, DATE, KEEP));
}

// HTTP/1.0 has no chunked encoding; the close delimits the body.
x = await run((res) => { res.write("ab"); res.end("cd"); }, { httpVersionMinor: 0 });
assert.equal(wire(x.socket), head("200 OK", DATE, "Connection: close") + "abcd");

// end() twice sends one response.
x = await run((res, events) => { res.end("a"); res.end(() => events.push("again")); });
assert.equal(wire(x.socket), length(1) + "a");
