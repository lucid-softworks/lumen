import assert from "node:assert/strict";
import http from "node:http";

function listen(server) {
  return new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", resolve);
  });
}
const first = http.createServer((req, res) => res.end("first:" + req.headers.host + ":" + req.url));
const second = http.createServer((req, res) => res.end("second:" + req.headers.host + ":" + req.url));
let upgradeHost, upgradePath;
first.on("upgrade", (req, socket) => {
  upgradeHost = req.headers.host;
  upgradePath = req.url;
  socket.write("HTTP/1.1 101 Switching Protocols\r\nUpgrade: echo\r\nConnection: Upgrade\r\n\r\n");
});

function request(options, mutate) {
  return new Promise((resolve, reject) => {
    const req = http.request(options, res => {
      let body = "";
      res.on("data", chunk => body += chunk);
      res.on("end", () => resolve([res.statusCode, body]));
      res.on("error", reject);
    });
    req.on("error", reject);
    mutate(req);
    req.end();
  });
}

await listen(first);
await listen(second);
try {
  const port = first.address().port;
  const otherPort = second.address().port;
  const options = { hostname: "127.0.0.1", port, agent: false, path: "/initial" };
  const expected = [200, `first:127.0.0.1:${port}:/initial`];
  assert.deepEqual(await request(options, () => {}), expected);
  assert.deepEqual(await request(options, req => {
    req.port = otherPort;
    assert.equal(req.port, otherPort);
  }), expected);
  assert.deepEqual(await request(options, req => {
    req.protocol = "ftp:";
    assert.equal(req.protocol, "ftp:");
  }), expected);

  // A custom lookup never consults external DNS. Both names reach localhost,
  // but only the original name may be resolved or used in the Host header.
  let lookupName;
  function lookup(name, options, callback) {
    lookupName = name;
    setTimeout(() => options.all
      ? callback(null, [{ address: "127.0.0.1", family: 4 }])
      : callback(null, "127.0.0.1", 4), 1);
  }
  assert.deepEqual(await request({ hostname: "original.invalid", port, agent: false, lookup, path: "/lookup" }, req => {
    req.host = "changed.invalid";
    assert.equal(req.host, "changed.invalid");
  }), [200, `first:original.invalid:${port}:/lookup`]);
  assert.equal(lookupName, "original.invalid");

  // The separate raw Upgrade path also uses the original destination and Host.
  const status = await new Promise((resolve, reject) => {
    const req = http.request({ ...options, path: "/upgrade", headers: { Connection: "Upgrade", Upgrade: "echo" } });
    req.on("error", reject);
    req.on("response", res => { res.resume(); reject(new Error("expected upgrade")); });
    req.on("upgrade", (res, socket) => {
      socket.destroy();
      resolve(res.statusCode);
    });
    req.host = "127.0.0.2";
    req.port = otherPort;
    req.protocol = "ftp:";
    req.end();
  });
  assert.equal(status, 101);
  assert.equal(upgradeHost, `127.0.0.1:${port}`);
  assert.equal(upgradePath, "/upgrade");
} finally {
  first.close();
  second.close();
}
