import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { Writable } from "node:stream";

const turn = () => new Promise(resolve => setTimeout(resolve, 20));

// A failing _final reaches every end() callback before 'error'.
{
  const events = [];
  const stream = new Writable({ final: callback => setTimeout(callback, 1, new Error("final failed")) });
  stream.on("error", error => events.push(["error", error.message]));
  stream.on("finish", () => events.push("finish"));
  stream.end(error => events.push(["first", error.message]));
  stream.end(error => events.push(["second", error.message]));
  await turn();
  assert.deepEqual(events, [["first", "final failed"], ["second", "final failed"], ["error", "final failed"]]);
  assert.equal(stream.writableFinished, false);
}

// Destroying a file stream cancels every pending end() callback.
{
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "lumen-end-state-"));
  const stream = fs.createWriteStream(path.join(directory, "file"));
  const events = [];
  stream.end("data", error => events.push(["first", error.code]));
  stream.end(error => events.push(["second", error.code]));
  stream.destroy();
  await turn();
  assert.deepEqual(events, [["first", "ERR_STREAM_DESTROYED"], ["second", "ERR_STREAM_DESTROYED"]]);
  assert.equal(stream.writableFinished, false);
  fs.rmSync(directory, { recursive: true, force: true });
}

globalThis.passed = true;
