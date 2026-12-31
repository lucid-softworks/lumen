import assert from "node:assert/strict";
import * as nodeFs from "node:fs";

// The Lumen global filesystem is string-only; Node's equivalent UTF-8 API is the oracle.
const files = globalThis.fs ?? {
  readFileSync: path => nodeFs.readFileSync(path, "utf8"),
  writeFileSync: nodeFs.writeFileSync,
  appendFileSync: nodeFs.appendFileSync,
  promises: {
    readFile: path => nodeFs.promises.readFile(path, "utf8"),
    writeFile: nodeFs.promises.writeFile,
  },
};
const root = process.argv[2];
const input = root + "/external.txt";
const sync = root + "/sync.txt";
const asyncPath = root + "/async.txt";
const scalar = "\u{10ffff}";
const decoded = new TextDecoder().decode(Uint8Array.of(0xf4, 0x8f, 0xbf, 0xbf));
assert.equal(decoded, scalar);
assert.equal(files.readFileSync(input), scalar);
assert.equal(await files.promises.readFile(input), scalar);
files.writeFileSync(sync, decoded);
assert.deepEqual([...nodeFs.readFileSync(sync)], [0xf4, 0x8f, 0xbf, 0xbf]);
assert.equal(files.readFileSync(sync), scalar);
files.appendFileSync(sync, "\ud800");
assert.deepEqual([...nodeFs.readFileSync(sync)], [0xf4, 0x8f, 0xbf, 0xbf, 0xef, 0xbf, 0xbd]);
assert.equal(files.readFileSync(sync), scalar + "\ufffd");
await files.promises.writeFile(asyncPath, decoded);
assert.deepEqual([...nodeFs.readFileSync(asyncPath)], [0xf4, 0x8f, 0xbf, 0xbf]);
assert.equal(await files.promises.readFile(asyncPath), scalar);
await files.promises.writeFile(asyncPath, "é\u0000" + scalar + "\udfff");
assert.deepEqual([...nodeFs.readFileSync(asyncPath)], [0xc3, 0xa9, 0, 0xf4, 0x8f, 0xbf, 0xbf, 0xef, 0xbf, 0xbd]);
assert.equal(await files.promises.readFile(asyncPath), "é\u0000" + scalar + "\ufffd");
