import assert from "node:assert/strict";
import { createServer } from "node:net";

const server = createServer(socket => {
  let request = "";
  socket.on("data", chunk => {
    request += chunk;
    const end = request.indexOf("\r\n\r\n");
    if (end === -1) return;
    const lines = request.slice(0, end).split("\r\n").filter(line => /^x-[a-z]+:/i.test(line));
    const body = JSON.stringify(lines);
    socket.end(
      "HTTP/1.1 200 OK\r\nContent-Length: " + body.length +
      "\r\nConnection: close\r\n\r\n" + body,
    );
  });
});
await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));

try {
  const url = "http://127.0.0.1:" + server.address().port + "/";
  async function check(input, expected, init) {
    assert.deepStrictEqual(await (await fetch(input, init)).json(), expected);
  }

  const pairs = [["X-Zebra", "1"], ["X-Apple", "2"], ["x-zebra", "3"]];
  const wire = ["X-Zebra: 1, 3", "X-Apple: 2"];
  const headers = new Headers(pairs);
  await check(url, ["X-Zebra: 1", "X-Apple: 2"], { headers: { "X-Zebra": "1", "X-Apple": "2" } });
  await check(url, wire, { headers: pairs });
  await check(url, wire, { headers });
  await check(url, wire, { headers: new Headers(headers) });
  const request = new Request(url, { headers });
  await check(request, wire);
  await check(new Request(request), wire);
  await check(request.clone(), wire);
  assert.deepStrictEqual([...request.headers], [["x-apple", "2"], ["x-zebra", "1, 3"]]);
  assert.equal(headers.has("sec-fetch-mode"), false);

  headers.set("x-zebra", "4");
  headers.append("X-ZEBRA", "5");
  await check(url, ["x-zebra: 4, 5", "X-Apple: 2"], { headers });
  headers.delete("x-zebra");
  headers.append("X-ZEBRA", "6");
  await check(url, ["X-Apple: 2", "X-ZEBRA: 6"], { headers });
  await check(request, wire);

  let reads = 0;
  const custom = new Headers(pairs);
  Object.defineProperty(custom, Symbol.iterator, {
    get() {
      reads++;
      return function* () {
        yield ["X-Custom", "override"];
        yield ["X-Another", "second"];
      };
    },
  });
  await check(url, ["X-Custom: override", "X-Another: second"], { headers: custom });
  assert.equal(reads, 1);
} finally {
  await new Promise(resolve => server.close(resolve));
}
