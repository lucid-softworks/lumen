use lumen_runtime::{Runtime, Value};

#[test]
fn stat_returns_bigints_when_asked() {
    let mut runtime = Runtime::new();
    let mut module = runtime
        .eval_module(
            r#"
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const wrong = [];
const check = (label, ok) => { if (!ok) wrong.push(label); };
const integers = ["dev", "ino", "mode", "nlink", "uid", "gid", "rdev", "size", "blksize", "blocks"];
const times = ["atime", "mtime", "ctime", "birthtime"];
const callback = (fn, ...args) => new Promise((resolve, reject) =>
    fn(...args, (error, value) => error ? reject(error) : resolve(value)));

const dir = fs.mkdtempSync(path.join(os.tmpdir(), "lumen-stat-bigint-"));
try {
    const file = path.join(dir, "file");
    fs.writeFileSync(file, "xyz");
    fs.utimesSync(file, 1700000000.123, 1700000000.65625);
    const fd = fs.openSync(file, "r");
    const handle = await fs.promises.open(file, "r");
    const bigint = { bigint: true };
    const plain = fs.statSync(file);
    for (const [name, stat] of Object.entries({
        statSync: fs.statSync(file, bigint),
        lstatSync: fs.lstatSync(file, bigint),
        fstatSync: fs.fstatSync(fd, bigint),
        stat: await callback(fs.stat, file, bigint),
        lstat: await callback(fs.lstat, file, bigint),
        fstat: await callback(fs.fstat, fd, bigint),
        "promises.stat": await fs.promises.stat(file, bigint),
        "promises.lstat": await fs.promises.lstat(file, bigint),
        "FileHandle.stat": await handle.stat(bigint),
    })) {
        check(`${name}: class`, stat.constructor.name === "BigIntStats" && !(stat instanceof fs.Stats));
        check(`${name}: isFile`, stat.isFile() && !stat.isDirectory());
        for (const key of integers) check(`${name}: ${key}`, typeof stat[key] === "bigint");
        check(`${name}: size value`, stat.size === 3n);
        for (const key of times) {
            const ms = stat[`${key}Ms`], ns = stat[`${key}Ns`];
            check(`${name}: ${key}`, typeof ns === "bigint" && ms === ns / 1000000n
                && stat[key].getTime() === Number(ms));
        }
        check(`${name}: mtimeMs value`, stat.mtimeMs === 1700000000656n);
        check(`${name}: mtimeNs value`, stat.mtimeNs === 1700000000656250000n);
    }
    check("plain stat", plain instanceof fs.Stats && plain.size === 3 && plain.mtimeNs === undefined
        && Math.trunc(plain.mtimeMs) === 1700000000656);
    const missing = path.join(dir, "missing");
    check("missing", fs.statSync(missing, { bigint: true, throwIfNoEntry: false }) === undefined);
    // Only the sync calls take throwIfNoEntry.
    const error = await fs.promises.lstat(missing, { throwIfNoEntry: false }).catch((e) => e);
    check("missing async lstat", error?.code === "ENOENT");
    fs.closeSync(fd);
    await handle.close();
} finally {
    fs.rmSync(dir, { recursive: true });
}

export default wrong.join("; ");
"#,
            "fs-stat-bigint.mjs",
        )
        .unwrap();
    let Value::Str(wrong) = module.get("default").unwrap() else {
        panic!("the module exports a string");
    };
    assert_eq!(&*wrong, "");
}
