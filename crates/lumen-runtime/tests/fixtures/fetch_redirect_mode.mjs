import assert from "node:assert/strict";
import { createServer, get } from "node:http";

const visits = [];
const server = createServer((req, res) => {
  visits.push(req.method + " " + req.url);
  if (req.url === "/next") {
    res.end("followed");
    return;
  }
  const [status, location] = req.url.slice(1).split("/");
  if (location !== "missing") res.setHeader("Location", "/next");
  res.writeHead(Number(status)).end(status === "304" || req.method === "HEAD" ? undefined : "original");
});
await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));

try {
  const url = "http://127.0.0.1:" + server.address().port;
  for (const status of [301, 302, 303, 307, 308]) {
    const path = "/" + status;
    const request = new Request(url + path, { redirect: "manual" });
    assert.equal(request.redirect, "manual");
    assert.equal(new Request(request).redirect, "manual");
    assert.equal(request.clone().redirect, "manual");
    assert.equal(new Request(request, { redirect: "follow" }).redirect, "follow");

    const manual = await fetch(request.clone(), { redirect: undefined });
    assert.equal(manual.status, status);
    assert.equal(manual.headers.get("location"), "/next");
    assert.equal(manual.url, url + path);
    assert.equal(manual.redirected, false);
    assert.equal(await manual.text(), "original");
    assert.deepStrictEqual(visits.splice(0), ["GET " + path]);

    await assert.rejects(fetch(request, { redirect: "error" }), TypeError);
    assert.deepStrictEqual(visits.splice(0), ["GET " + path]);
    await assert.rejects(fetch(url + path + "/missing", { redirect: "error" }), TypeError);
    assert.deepStrictEqual(visits.splice(0), ["GET " + path + "/missing"]);

    const followed = await fetch(url + path);
    assert.equal(followed.status, 200);
    assert.equal(followed.url, url + "/next");
    assert.equal(followed.redirected, true);
    assert.equal(await followed.text(), "followed");
    assert.deepStrictEqual(visits.splice(0), ["GET " + path, "GET /next"]);
  }

  for (const mode of ["error", "manual", "follow"]) {
    for (const status of [304, 306]) {
      const response = await fetch(url + "/" + status, { redirect: mode });
      assert.equal(response.status, status);
      assert.equal(response.redirected, false);
      await response.text();
      assert.deepStrictEqual(visits.splice(0), ["GET /" + status]);
    }
  }

  const missing = await fetch(url + "/302/missing");
  assert.equal(missing.status, 302);
  assert.equal(missing.redirected, false);
  assert.equal(await missing.text(), "original");
  assert.deepStrictEqual(visits.splice(0), ["GET /302/missing"]);

  const head = await fetch(url + "/303", { method: "HEAD" });
  assert.equal(await head.text(), "");
  assert.deepStrictEqual(visits.splice(0), ["HEAD /303", "HEAD /next"]);

  const node = await new Promise((resolve, reject) => {
    get(url + "/302", response => {
      response.setEncoding("utf8");
      let body = "";
      response.on("data", chunk => { body += chunk; });
      response.on("end", () => resolve([response.statusCode, response.headers.location, body]));
    }).on("error", reject);
  });
  assert.deepStrictEqual(node, [302, "/next", "original"]);
  assert.deepStrictEqual(visits.splice(0), ["GET /302"]);

  assert.equal(new Request(url).redirect, "follow");
  const getter = Object.getOwnPropertyDescriptor(Request.prototype, "redirect").get;
  assert.throws(() => getter.call(Object.create(Request.prototype)), TypeError);
  for (const invalid of [null, 0, "MANUAL", "invalid", Symbol("manual")]) {
    assert.throws(() => new Request(url, { redirect: invalid }), TypeError);
    await assert.rejects(fetch(url, { redirect: invalid }), TypeError);
  }
  let reads = 0;
  const once = new Request(url, { get redirect() { reads++; return "manual"; } });
  assert.equal(once.redirect, "manual");
  assert.equal(reads, 1);
  assert.deepStrictEqual(visits, []);

  // A Proxy can pass instanceof while lacking the redirect-mode internal slot.
  // Node 24 and 26 reject this input; do not fall back to follow. The getter
  // itself is branded, and ordinary Request subclasses remain valid.
  for (const redirect of ["manual", "error"]) {
    const request = new Request(url + "/302", { redirect });
    const proxy = new Proxy(request, {});
    assert.throws(() => new Request(proxy), TypeError);
    assert.throws(() => new Request(proxy, { redirect: undefined }), TypeError);
    assert.throws(() => new Request(proxy, { redirect: "follow" }), TypeError);
    await assert.rejects(fetch(proxy), TypeError);
    await assert.rejects(fetch(proxy, { redirect: "follow" }), TypeError);
    assert.deepStrictEqual(visits, []);
    assert.equal(new Request(new class extends Request {}(url, { redirect })).redirect, redirect);
  }
  const forged = Object.create(Request.prototype);
  assert.throws(() => new Request(forged), TypeError);
  await assert.rejects(fetch(forged), TypeError);
  assert.deepStrictEqual(visits, []);
} finally {
  await new Promise(resolve => server.close(resolve));
}
