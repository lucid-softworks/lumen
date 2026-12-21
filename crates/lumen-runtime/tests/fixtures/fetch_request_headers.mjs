import { createServer } from "node:http";
import assert from "node:assert/strict";

const server = createServer((req, res) => {
  res.end(JSON.stringify([req.headers["accept-language"], req.headers["sec-fetch-mode"]]));
});
await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
try {
  const url = "http://127.0.0.1:" + server.address().port + "/";
  async function check(input, init, expected) {
    const response = await fetch(input, init);
    assert.deepEqual(await response.json(), expected);
  }
  await check(url, undefined, ["*", "cors"]);
  const request = new Request(url, { mode: "no-cors", headers: { "Accept-Language": "fr" } });
  await check(request.clone(), undefined, ["fr", "no-cors"]);
  await check(request, {
    mode: "same-origin",
    headers: { "accept-language": "", "sec-fetch-mode": "cors" },
  }, ["", "same-origin"]);
  assert.equal(request.mode, "no-cors");
  assert.equal(request.headers.has("sec-fetch-mode"), false);
  assert.equal(new Request(url).headers.has("accept-language"), false);
  assert.throws(() => new Request(url, { mode: "navigate" }), TypeError);
  assert.throws(() => new Request(url, { mode: "invalid" }), TypeError);
  assert.throws(() => new Request(url, { mode: "no-cors", method: "PUT" }), TypeError);
  assert.throws(() => new Request(url, {
    mode: "no-cors", method: "POST", body: new ReadableStream(), duplex: "half",
  }), TypeError);
} finally {
  await new Promise(resolve => server.close(resolve));
}
