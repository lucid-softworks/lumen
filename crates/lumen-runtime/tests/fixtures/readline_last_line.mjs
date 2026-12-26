import assert from "node:assert/strict";
import { createInterface } from "node:readline";
import { createInterface as createPromisesInterface } from "node:readline/promises";
import { Readable } from "node:stream";

function input(chunks) {
  const stream = new Readable({ read() {} });
  for (const chunk of chunks) stream.push(chunk);
  stream.push(null);
  return stream;
}

const events = (chunks) => new Promise((resolve) => {
  const lines = [];
  createInterface({ input: input(chunks) })
    .on("line", (line) => lines.push(line))
    .on("close", () => resolve(lines));
});

async function iterate(create, chunks) {
  const lines = [];
  for await (const line of create({ input: input(chunks), crlfDelay: Infinity })) lines.push(line);
  return lines;
}

const euro = Buffer.from("\u20ac");
const separator = Buffer.from("a\u2028b\n");
for (const [chunks, expected] of [
  [["a\nb"], ["a", "b"]],
  [["a\nb\n"], ["a", "b"]],
  [["a\r\nb\r\n\r\nc"], ["a", "b", "", "c"]],
  [["a\nb", "c"], ["a", "bc"]],
  [["only"], ["only"]],
  [["a\n "], ["a", " "]],
  [["a\r"], ["a"]],
  [["a\rb\n"], ["a", "b"]],
  [["a\u2028b\n"], ["a", "b"]],
  [["a\u2029b\n"], ["a", "b"]],
  [["a\r", "\nb\n"], ["a", "b"]],
  [["a\r", "\r\nb\u2029c"], ["a", "", "b", "c"]],
  [[separator.subarray(0, 2), separator.subarray(2)], ["a", "b"]],
  [["\n"], [""]],
  [[], []],
  // A character split between two chunks, with and without a newline after it.
  [[euro.subarray(0, 1), euro.subarray(1), "\nz"], ["\u20ac", "z"]],
  [["a\n", euro.subarray(0, 2), euro.subarray(2)], ["a", "\u20ac"]],
]) {
  assert.deepEqual(await events(chunks), expected);
  assert.deepEqual(await iterate(createInterface, chunks), expected);
  assert.deepEqual(await iterate(createPromisesInterface, chunks), expected);
}

// Closing the interface drops an unfinished line.
const stream = new Readable({ read() {} });
const rl = createInterface({ input: stream });
const lines = [];
const closed = new Promise((resolve) => rl.on("close", resolve));
rl.on("line", (line) => { lines.push(line); rl.close(); });
stream.push("a\nb");
await closed;
stream.push(null);
await events(["let the stream end"]);
assert.deepEqual(lines, ["a"]);

// A last line without a newline does not answer a question.
const answers = [];
const asking = createInterface({ input: input(["yes\nno"]) });
asking.question("", (first) => {
  answers.push(first);
  asking.question("", (second) => answers.push(second));
});
await new Promise((resolve) => asking.on("close", resolve));
assert.deepEqual(answers, ["yes"]);

// A trailing CR answers a question even before the next chunk arrives.
const source = new Readable({ read() {} });
const prompt = createInterface({ input: source });
let answer;
prompt.question("", (line) => { answer = line; });
source.emit("data", "yes\r");
assert.equal(answer, "yes");
prompt.close();
