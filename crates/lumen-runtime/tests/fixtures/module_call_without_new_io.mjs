import assert from "node:assert/strict";
import { ChildProcess } from "node:child_process";
import dgram from "node:dgram";
import { once } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import readline from "node:readline";
import { Interface as PromiseInterface } from "node:readline/promises";
import { PassThrough } from "node:stream";
import tty from "node:tty";
import { inherits } from "node:util";
import zlib from "node:zlib";

function legacyOf(Base) {
  function Legacy(...args) { Base.apply(this, args); this.ready = true; }
  inherits(Legacy, Base);
  return Legacy;
}

async function collect(stream) {
  const chunks = [];
  for await (const chunk of stream) chunks.push(chunk);
  return Buffer.concat(chunks).toString();
}

// fs: write a file, then read a range of it back.
const directory = fs.mkdtempSync(path.join(os.tmpdir(), "legacy-streams-"));
const file = path.join(directory, "data");
const writer = new (legacyOf(fs.WriteStream))(file, { encoding: "utf8" });
writer.end("hello legacy");
await once(writer, "close");
assert.equal(writer.bytesWritten, 12);
const reader = new (legacyOf(fs.ReadStream))(file, { start: 6 });
assert.equal(await collect(reader), "legacy");
// The encoding option applies to strings.
const hex = new (legacyOf(fs.WriteStream))(file, { encoding: "hex" });
hex.end("6f6c64");
await once(hex, "close");
assert.equal(fs.readFileSync(file, "utf8"), "old");
fs.rmSync(directory, { recursive: true });

// zlib: each pair made the old way restores the input.
const input = "compress me ".repeat(20);
for (const [compress, decompress] of [
  ["Gzip", "Gunzip"], ["Gzip", "Unzip"], ["Deflate", "Inflate"],
  ["DeflateRaw", "InflateRaw"], ["BrotliCompress", "BrotliDecompress"],
]) {
  const source = new (legacyOf(zlib[compress]))();
  const sink = new (legacyOf(zlib[decompress]))();
  source.pipe(sink);
  source.end(input);
  assert.equal(await collect(sink), input, `${compress} ${decompress}`);
}
// Options reach the stream.
assert.equal(new (legacyOf(zlib.Gzip))({ highWaterMark: 9 }).writableHighWaterMark, 9);

// readline
const source = new PassThrough();
const lines = [];
const reading = new (legacyOf(readline.Interface))({ input: source });
reading.on("line", (line) => lines.push(line));
source.end("one\ntwo\n");
await once(reading, "close");
assert.deepEqual(lines, ["one", "two"]);

// The promise interface extends the callback one.
const questions = new PassThrough();
const asking = new PromiseInterface({ input: questions });
const answer = asking.question("");
questions.write("yes\n");
assert.equal(await answer, "yes");
asking.close();

// dgram: a socket sends to itself.
const socket = new (legacyOf(dgram.Socket))("udp4");
socket.bind(0, "127.0.0.1");
await once(socket, "listening");
const received = once(socket, "message");
socket.send("datagram", socket.address().port, "127.0.0.1");
assert.equal(String((await received)[0]), "datagram");
socket.close();

// tty
const input0 = new (legacyOf(tty.ReadStream))(0);
input0.setRawMode(true);
assert.equal(input0.isRaw, true);
input0.setRawMode(false);
const output = new (legacyOf(tty.WriteStream))(1);
await new Promise((resolve, reject) => output.write("", (error) => (error ? reject(error) : resolve())));

// A child process object that never spawned has nothing to kill.
assert.equal(new (legacyOf(ChildProcess))().kill(), false);
