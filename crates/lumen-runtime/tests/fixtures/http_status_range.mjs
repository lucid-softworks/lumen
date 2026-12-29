import assert from "node:assert/strict";
import { createServer, get } from "node:http";

const server = createServer((req, res) => {
  const [, status, how] = req.url.split("/");
  if (how === "property") res.statusCode = Number(status);
  else if (how === "message") res.writeHead(Number(status), "Odd", { "x-sent": "yes" });
  else res.writeHead(Number(status));
  res.end("body");
});
await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
const { port } = server.address();

function request(path) {
  return new Promise((resolve, reject) => {
    get({ host: "127.0.0.1", port, path, agent: false }, res => {
      let body = "";
      res.on("data", chunk => body += chunk);
      res.on("end", () => resolve([res.statusCode, res.statusMessage, res.headers["x-sent"], body]));
    }).on("error", reject);
  });
}

try {
  for (const status of [599, 600, 999]) {
    assert.deepEqual(await request(`/${status}`), [status, "unknown", undefined, "body"]);
    assert.deepEqual(await request(`/${status}/property`), [status, "unknown", undefined, "body"]);
    assert.deepEqual(await request(`/${status}/message`), [status, "Odd", "yes", "body"]);

    const response = await fetch(`http://127.0.0.1:${port}/${status}/message`);
    const clone = response.clone();
    for (const each of [response, clone]) {
      assert.deepEqual([each.status, each.ok, each.statusText, await each.text()], [status, false, "Odd", "body"]);
    }
  }
  // The constructor keeps the range that the Fetch standard gives it.
  for (const status of [199, 600, 999]) assert.throws(() => new Response(null, { status }), RangeError);
} finally {
  await new Promise(resolve => server.close(resolve));
}
