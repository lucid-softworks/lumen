import assert from "node:assert/strict";
import http2 from "node:http2";

const server = http2.createServer();
server.on("stream", stream => {
  stream.respond({ ":status": 200 });
  stream.write("ok");
  stream.end();
});
await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
const session = http2.connect("http://127.0.0.1:" + server.address().port);
const events = [];
try {
  await new Promise((resolve, reject) => {
    const request = session.request({ ":path": "/" });
    request.on("response", headers => events.push("response:" + headers[":status"]));
    request.on("data", chunk => events.push("data:" + chunk.toString()));
    request.once("error", reject);
    request.once("end", () => {
      events.push("end");
      resolve();
    });
    request.end();
  });
} finally {
  session.close();
  server.close();
}
assert.deepEqual(events, ["response:200", "data:ok", "end"]);
