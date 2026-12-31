import assert from "node:assert/strict";
import fs from "node:fs";
import crypto from "node:crypto";
import tls from "node:tls";
import os from "node:os";
import path from "node:path";
import { inherits } from "node:util";

function legacyOf(Base) {
  function Legacy(...args) { this.result = Base.apply(this, args); }
  inherits(Legacy, Base);
  return Legacy;
}

for (const [Base, args] of [
  [crypto.Hash, ["sha256"]],
  [crypto.Hmac, ["sha256", "secret"]],
  [tls.SecureContext, []],
]) {
  const direct = Base(...args);
  assert.ok(direct instanceof Base, Base.name);
  assert.ok(Base.call({}, ...args) instanceof Base);
  const target = Object.create(Base.prototype);
  const result = Base.apply(target, args);
  if (Base === crypto.Hash) {
    // Hash uses new.target: its legacy call returns a fresh instance.
    assert.ok(result instanceof Base && result !== target);
  } else {
    assert.equal(result, undefined);
  }
  const Legacy = legacyOf(Base);
  const legacy = new Legacy(...args);
  assert.ok(legacy instanceof Legacy && legacy instanceof Base);
  assert.equal(legacy.result instanceof Base, Base === crypto.Hash);
  class Modern extends Base {}
  const modern = new Modern(...args);
  assert.ok(modern instanceof Modern && modern instanceof Base);
  assert.equal(Object.getPrototypeOf(Modern), Base);
  assert.equal(direct.constructor.prototype, Base.prototype);
  assert.ok(!Object.keys(Base.prototype).includes("constructor"));
  function Foreign() {}
  const foreign = Reflect.construct(Base, args, Foreign);
  if (Base === crypto.Hash) {
    assert.ok(foreign instanceof Foreign && !(foreign instanceof Base));
  } else {
    assert.ok(foreign instanceof Base && !(foreign instanceof Foreign));
  }
  if (Base === tls.SecureContext) {
    for (const context of [direct, target, legacy, modern, tls.createSecureContext()]) {
      assert.ok(context.context && typeof context.context === "object");
    }
  } else {
    const reference = Base === crypto.Hash
      ? crypto.createHash("sha256").update("abc").digest("hex")
      : crypto.createHmac("sha256", "secret").update("abc").digest("hex");
    const initialized = Base === crypto.Hash ? [direct, result, legacy.result, modern] : [direct, target, legacy, modern];
    for (const instance of initialized) assert.equal(instance.update("abc").digest("hex"), reference);
  }
}

const { Stats } = fs;
const StatsLegacy = legacyOf(Stats);
const values = [1, 0o100644, 2, 3, 4, 5, 6, 7, 8, 9, 1000, 1100, 1200, 1300];
const stat = new StatsLegacy(...values);
assert.ok(stat instanceof StatsLegacy && stat instanceof Stats);
assert.equal(stat.result, undefined);
assert.ok(stat.isFile() && !stat.isDirectory());
assert.equal(stat.mode, values[1]);
assert.equal(stat.size, values[8]);
assert.equal(stat.atime.getTime(), values[10]);
assert.equal(stat.birthtime.getTime(), values[13]);
assert.ok(!new StatsLegacy().isFile());
assert.ok(Number.isNaN(new Stats().mtime.getTime()));
assert.throws(() => Stats(), TypeError);
const receiver = {};
assert.equal(Stats.apply(receiver, values), undefined);
assert.equal(receiver.mode, values[1]);
assert.equal(receiver.size, values[8]);
class ModernStats extends Stats {}
const modernStat = new ModernStats(...values);
assert.ok(modernStat instanceof ModernStats && modernStat instanceof Stats);
assert.equal(modernStat.isFile(), true);
assert.equal(Object.getPrototypeOf(ModernStats), Stats);
assert.equal(new Stats(...values).constructor.prototype, Stats.prototype);
const reflected = Reflect.construct(Stats, values, ModernStats);
assert.ok(reflected instanceof ModernStats && reflected.isFile());
for (const [mode, method] of [[0o040755, "isDirectory"], [0o120777, "isSymbolicLink"],
  [0o020666, "isCharacterDevice"]]) {
  assert.equal(new Stats(0, mode)[method](), true);
}
if (process.platform !== "win32") {
  assert.equal(new Stats(0, 0o060600).isBlockDevice(), true);
  assert.equal(new Stats(0, 0o010600).isFIFO(), true);
  assert.equal(new Stats(0, 0o140600).isSocket(), true);
}

// Constructed millisecond fields are left untouched until a date is first read.
let coerced = 0;
const delayedMs = { valueOf() { coerced++; return 1000.75; } };
const delayed = new Stats(...values.slice(0, 10), delayedMs);
assert.equal(coerced, 0);
assert.equal(delayed.atimeMs, delayedMs);
assert.equal(delayed.atime.getTime(), 1001);
assert.equal(coerced, 1);
assert.equal(delayed.atime.getTime(), 1001);
assert.equal(coerced, 1);
delayed.atime = new Date(2000);
assert.equal(delayed.atime.getTime(), 2000);
assert.equal(new Stats(...values.slice(0, 10), -1000.75).atime.getTime(), -1001);

// Ordinary native stat results keep the actual metadata, including lstat and
// descriptor paths; they must not flow through the public positional overload.
const dir = fs.mkdtempSync(path.join(os.tmpdir(), "lumen-value-constructors-"));
try {
  const file = path.join(dir, "file");
  fs.writeFileSync(file, "abc");
  const fd = fs.openSync(file, "r");
  try {
    for (const native of [fs.statSync(file), fs.lstatSync(file), fs.fstatSync(fd)]) {
      assert.ok(native instanceof Stats && native.isFile() && !native.isDirectory());
      assert.equal(native.size, 3);
      assert.equal(typeof native.mode, "number");
      assert.ok(Number.isFinite(native.mtime.getTime()));
    }
    const big = fs.fstatSync(fd, { bigint: true });
    assert.ok(!(big instanceof Stats) && big.isFile());
    assert.equal(big.size, 3n);
    assert.equal(typeof big.mtimeNs, "bigint");
  } finally {
    fs.closeSync(fd);
  }
  assert.ok(fs.statSync(dir).isDirectory());
  if (process.platform !== "win32") {
    const link = path.join(dir, "link");
    fs.symlinkSync(file, link);
    assert.ok(fs.lstatSync(link).isSymbolicLink());
    assert.ok(fs.statSync(link).isFile());
  }
} finally {
  fs.rmSync(dir, { recursive: true });
}

// Node caches public Stats dates as ordinary writable, enumerable and
// configurable own properties, both for first access and assignment.
for (const name of ["atime", "mtime", "ctime", "birthtime"]) {
  const proto = Object.getOwnPropertyDescriptor(Stats.prototype, name);
  assert.equal(typeof proto.get, "function");
  assert.equal(typeof proto.set, "function");
  assert.equal(proto.enumerable, true);
  assert.equal(proto.configurable, true);
  for (const action of ["get", "set"]) {
    const publicStat = new Stats(...values);
    assert.equal(Object.getOwnPropertyDescriptor(publicStat, name), undefined);
    assert.equal(Object.keys(publicStat).includes(name), false);
    assert.equal(Object.hasOwn({ ...publicStat }, name), false);
    assert.equal(Object.hasOwn(JSON.parse(JSON.stringify(publicStat)), name), false);
    const date = action === "get" ? publicStat[name] : new Date(5000);
    if (action === "set") publicStat[name] = date;
    assert.deepEqual(Object.getOwnPropertyDescriptor(publicStat, name), {
      value: date, writable: true, enumerable: true, configurable: true,
    });
    assert.equal(publicStat[name], date);
    assert.equal(Object.keys(publicStat).includes(name), true);
    assert.equal(Object.hasOwn({ ...publicStat }, name), true);
    assert.equal(Object.hasOwn(JSON.parse(JSON.stringify(publicStat)), name), true);
    assert.equal(delete publicStat[name], true);
    assert.equal(Object.getOwnPropertyDescriptor(publicStat, name), undefined);
  }
}
