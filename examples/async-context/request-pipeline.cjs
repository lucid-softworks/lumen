"use strict";

const assert = require("node:assert/strict");
const http = require("node:http");
const fs = require("node:fs/promises");
const { AsyncLocalStorage } = require("node:async_hooks");
const { setTimeout: delay } = require("node:timers/promises");

const requests = new AsyncLocalStorage();
const spans = new AsyncLocalStorage();
const observations = [];

function record(stage) {
  const request = requests.getStore();
  assert(request, `Missing request context in ${stage}`);
  observations.push({ request: request.id, stage, span: spans.getStore() });
}

async function processRequest() {
  const request = requests.getStore();
  record("start");
  const [sourceBytes] = await Promise.all([
    spans.run("filesystem", async () => {
      const source = await fs.readFile(__filename);
      record("file-read");
      return source.length;
    }),
    spans.run("timer", async () => {
      await delay(request.id === "slow" ? 10 : 1);
      await new Promise(resolve => process.nextTick(resolve));
      record("timer-and-tick");
    }),
  ]);
  assert.equal(spans.getStore(), undefined);

  try {
    await spans.run("validation", async () => {
      await Promise.resolve();
      record("validate");
      if (request.id === "reject") throw new Error("Rejected by validation");
    });
  } catch (error) {
    record("recovered");
    return { id: request.id, status: "recovered", reason: error.message };
  }

  record("complete");
  return { id: request.id, status: "ok", sourceBytes };
}

function sendRequest(port, id) {
  return new Promise((resolve, reject) => {
    const request = http.get({ hostname: "127.0.0.1", port, path: "/" + id }, response => {
      let body = "";
      response.setEncoding("utf8");
      response.on("data", chunk => { body += chunk; });
      response.on("end", () => {
        try {
          resolve(JSON.parse(body));
        } catch (error) {
          reject(error);
        }
      });
    });
    request.on("error", reject);
  });
}

async function main() {
  const server = http.createServer((request, response) => {
    requests.run({ id: request.url.slice(1) }, () => {
      processRequest().then(result => {
        response.setHeader("content-type", "application/json");
        response.end(JSON.stringify(result));
      }, error => {
        response.statusCode = 500;
        response.end(JSON.stringify({ error: error.message }));
      });
    });
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));

  try {
    const results = await Promise.all(
      ["slow", "fast", "reject"].map(id => sendRequest(server.address().port, id)),
    );
    assert.deepEqual(results.map(result => result.id), ["slow", "fast", "reject"]);
    assert.equal(results[2].status, "recovered");
    assert.equal(requests.getStore(), undefined);
    console.log(JSON.stringify({ results, observations }, null, 2));
  } finally {
    await new Promise((resolve, reject) => server.close(error => {
      if (error) reject(error);
      else resolve();
    }));
  }
}

main().catch(error => {
  console.error(error);
  process.exitCode = 1;
});
