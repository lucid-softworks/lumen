// Run the installed Yallist 5 CommonJS implementation unmodified in each
// shell. npm bundles it on many Node installations. No dependency downloads.
import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';
import { fileURLToPath } from 'node:url';

function library() {
  if (process.env.YALLIST_FILE) return process.env.YALLIST_FILE;
  const npm = process.env.PATH.split(delimiter).map(dir => join(dir, 'npm')).find(existsSync);
  return createRequire(npm ? realpathSync(npm) : import.meta.url).resolve('yallist');
}

// Move active jobs to the back of a round-robin queue. Charge the cost
// of every batch and validate all links and identities after timing.
function exercise(Yallist) {
  function rotate(list, count) {
    let checksum = 0;
    for (let i = 0; i < count; i++) {
      checksum = (checksum + list.head.value) | 0;
      list.pushNode(list.head);
    }
    return checksum;
  }
  const list = new Yallist();
  for (let i = 0; i < 256; i++) list.push(i);
  let total = 0, moves = 0;
  const start = Date.now();
  for (let batch = 0; batch < 6000; batch++) {
    const count = 128 + (batch & 63);
    total += rotate(list, count);
    moves += count;
  }
  let prev, pos = 0;
  for (let node = list.head; node; node = node.next) {
    if (pos >= 256 || node.list !== list || node.prev !== prev ||
        node.value !== ((moves + pos) & 255)) throw Error('Invalid queue');
    prev = node;
    pos++;
  }
  const tail = moves % 256;
  const expected = Math.floor(moves / 256) * 32640 + tail * (tail - 1) / 2;
  if (prev !== list.tail || pos !== 256 || list.length !== pos || total !== expected) {
    throw Error('Incorrect rotation count or links');
  }
  console.log('yallist', Date.now() - start, total);
}

const source = readFileSync(library(), 'utf8');
const engines = process.argv.slice(2);
if (!engines.length) engines.push(fileURLToPath(new URL('../target/release/lumen', import.meta.url)));
const dir = mkdtempSync(join(tmpdir(), 'lumen-queue-'));
try {
  const script = join(dir, 'run.js');
  writeFileSync(script, `var lib=(function(exports){\n${source}\nreturn exports;})({});\n(${exercise})(lib.Yallist);`);
  for (const engine of engines) {
    const output = execFileSync(engine, [script], { encoding: 'utf8', timeout: 60000 });
    if (!/^yallist \d+ \d+\s*$/.test(output)) throw Error(output);
    console.log(engine, output.trim());
  }
} finally {
  rmSync(dir, { recursive: true, force: true });
}
