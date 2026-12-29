import http from "node:http";
import net from "node:net";
import assert from "node:assert/strict";

const fields = ["X-A", "1", "X-B", "2", "x-a", "3"];
const grouped = ["X-A", "1", "X-A", "3", "X-B", "2"];
const cookies = ["Set-Cookie", "a=1", "X-B", "2", "set-cookie", "b=2"];
const selected = (res, pattern = /^x-/i) => res.rawHeaders.flatMap((name, i) =>
  i % 2 === 0 && pattern.test(name) ? [name, res.rawHeaders[i + 1]] : []);
let inbound;
const server = http.createServer((req, res) => {
  if (req.url === "/direct") res.writeHead(200, fields);
  else if (req.url === "/nested") res.writeHead(200, [["X-A", "1"], ["X-B", "2"], ["x-a", "3"]]);
  else if (req.url === "/object") res.writeHead(200, {"X-A": "1", "X-B": "2", "x-a": "3"});
  else if (req.url === "/append") {
    res.setHeader("X-A", "1");
    res.setHeader("X-B", "2");
    res.appendHeader("x-a", "3");
  } else if (req.url === "/cached") {
    res.setHeader("X-A", "old");
    res.writeHead(200, fields);
  } else if (req.url === "/removed") {
    res.setHeader("X-Removed", "old");
    res.removeHeader("X-Removed");
    assert.deepEqual(res.getHeaderNames(), []);
    res.writeHead(200, fields);
  } else if (req.url === "/cookies") {
    res.writeHead(200, cookies);
  } else if (req.url === "/inbound") {
    inbound = { raw: selected(req), combined: req.headers["x-a"], distinct: req.headersDistinct["x-a"] };
  } else {
    throw Error("unexpected fixture path " + req.url);
  }
  res.end();
});
await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
const port = server.address().port;
const get = path => new Promise((resolve, reject) => {
  http.get({ host: "127.0.0.1", port, path, headers: { Connection: "close" } }, res => {
    res.on("error", reject);
    res.resume().on("end", () => resolve(res));
  }).on("error", reject);
});
try {
  for (const [path, expected] of [
    ["/direct", fields], ["/nested", fields], ["/object", fields], ["/append", grouped],
    ["/cached", grouped], ["/removed", grouped],
  ]) {
    const response = await get(path);
    assert.deepEqual(selected(response), expected, path + " wire order");
    assert.equal(response.headers["x-a"], "1, 3");
    assert.deepEqual(response.headersDistinct["x-a"], ["1", "3"]);
  }
  const response = await get("/cookies");
  assert.deepEqual(selected(response, /^(set-cookie|x-b)$/i), cookies);
  assert.deepEqual(response.headers["set-cookie"], ["a=1", "b=2"]);
  await new Promise((resolve, reject) => {
    const socket = net.connect(port, "127.0.0.1", () => {
      socket.write("GET /inbound HTTP/1.1\r\nHost: localhost\r\nX-A: 1\r\nX-B: 2\r\nx-a: 3\r\nConnection: close\r\n\r\n");
    });
    socket.resume().on("close", resolve).on("error", reject);
  });
  assert.deepEqual(inbound, { raw: fields, combined: "1, 3", distinct: ["1", "3"] });
} finally {
  await new Promise(resolve => server.close(resolve));
}
