import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";

const suffix = "\u{10ffff}", root = "http://e.com/";
const key = "LUMEN_BOUNDARY_" + suffix;
const expected = root + suffix;
const encoded = root + "%F4%8F%BF%BF";
if (process.argv[2] === "child") {
  assert.equal(process.argv[3], expected);
  assert.equal(process.env.LUMEN_BOUNDARY_URL, expected);
  assert.equal(process.env[key], expected);
  assert.equal(new URL(process.argv[3]).href, encoded);
  assert.equal(new URL(process.env.LUMEN_BOUNDARY_URL).href, encoded);
  console.log("scalar-ok");
} else {
  assert.equal(process.argv[2], expected);
  assert.equal(process.env.LUMEN_BOUNDARY_URL, expected);
  assert.equal(process.env[key], expected);
  assert.equal(new URL(process.argv[2]).href, encoded);
  assert.equal(new Request(process.env.LUMEN_BOUNDARY_URL).url, encoded);

  const childArgs = [process.argv[1], "child", process.env.LUMEN_BOUNDARY_URL];
  const childEnv = { LUMEN_BOUNDARY_URL: process.env.LUMEN_BOUNDARY_URL, [key]: process.env[key] };
  assert.equal(execFileSync(process.execPath, childArgs, { env: childEnv, encoding: "utf8" }).trim(), "scalar-ok");
  assert.equal(execFileSync(process.execPath, childArgs, { encoding: "utf8" }).trim(), "scalar-ok");
  const asyncChild = spawn(process.execPath, childArgs, { env: childEnv });
  let stdout = "";
  asyncChild.stdout.on("data", chunk => { stdout += chunk.toString(); });
  const status = await new Promise((resolve, reject) => {
    asyncChild.once("error", reject);
    asyncChild.once("close", resolve);
  });
  assert.equal(status, 0);
  assert.equal(stdout.trim(), "scalar-ok");

  process.env[key] = expected;
  assert.equal(process.env[key], expected);
  delete process.env[key];
  assert.equal(process.env[key], undefined);
}
