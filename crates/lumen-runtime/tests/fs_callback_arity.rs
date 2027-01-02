use lumen_runtime::{Runtime, Value};

#[test]
fn fs_callbacks_pass_only_error_when_there_is_no_result() {
    let mut runtime = Runtime::new();
    let mut module = runtime
        .eval_module(
            r#"
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import util from "node:util";

const wrong = [];
const check = (label, ok) => { if (!ok) wrong.push(label); };
const call = (fn, ...args) => new Promise((resolve) => {
    fn(...args, (...cbArgs) => resolve(cbArgs));
});
const checkVoid = (label, args) => {
    check(`${label}: len=${args.length}, err=${args[0]}`, args.length === 1 && args[0] === null);
};
const checkValue = (label, args, predicate) => {
    check(
        `${label}: len=${args.length}, err=${args[0]}`,
        args.length === 2 && args[0] === null && predicate(args[1]),
    );
};
const checkThree = (label, args, expectedCount, expectedTarget) => {
    check(
        `${label}: len=${args.length}, err=${args[0]}, count=${args[1]}`,
        args.length === 3 && args[0] === null && args[1] === expectedCount && args[2] === expectedTarget,
    );
};
const checkError = (label, args) => {
    check(`${label}: len=${args.length}, err=${args[0]}`, args.length === 1 && args[0] instanceof Error);
};

const dir = fs.mkdtempSync(path.join(os.tmpdir(), "lumen-fs-callback-arity-"));
try {
    const file = path.join(dir, "a.txt");
    const copied = path.join(dir, "b.txt");
    const cpDest = path.join(dir, "c.txt");
    const renamed = path.join(dir, "d.txt");
    const hardLink = path.join(dir, "hard.txt");
    const subDir = path.join(dir, "nested", "child");
    const emptyDir = path.join(dir, "empty");
    const linkPath = path.join(dir, "link");
    const missing = path.join(dir, "missing");

    // Void path operations receive only (null).
    checkVoid("writeFile", await call(fs.writeFile, file, "hello"));
    checkVoid("appendFile", await call(fs.appendFile, file, "!"));
    checkVoid("access", await call(fs.access, file));
    checkVoid("chmod", await call(fs.chmod, file, 0o666));
    checkVoid("copyFile", await call(fs.copyFile, file, copied));
    checkVoid("cp", await call(fs.cp, file, cpDest));
    checkVoid("rename", await call(fs.rename, cpDest, renamed));
    checkVoid("link", await call(fs.link, file, hardLink));
    checkVoid("unlink", await call(fs.unlink, hardLink));
    checkVoid("truncate", await call(fs.truncate, copied, 3));
    checkVoid("rm", await call(fs.rm, renamed));

    // Recursive mkdir returns a path when creating a new directory.
    checkValue("mkdir recursive new", await call(fs.mkdir, subDir, { recursive: true }), v => typeof v === "string");

    fs.mkdirSync(emptyDir);
    checkVoid("rmdir", await call(fs.rmdir, emptyDir));

    if (process.platform === "win32") {
        checkVoid("symlink junction", await call(fs.symlink, subDir, linkPath, "junction"));
    } else {
        checkVoid("symlink", await call(fs.symlink, file, linkPath));
    }
    checkValue("readlink", await call(fs.readlink, linkPath), v => typeof v === "string");

    // Result-bearing path operations keep (null, value).
    checkValue("readFile buffer", await call(fs.readFile, file), v => Buffer.isBuffer(v) && v.toString() === "hello!");
    checkValue("readFile utf8", await call(fs.readFile, file, "utf8"), v => v === "hello!");
    checkValue("stat", await call(fs.stat, file), v => v instanceof fs.Stats && v.size === 6);
    checkValue("lstat", await call(fs.lstat, file), v => v instanceof fs.Stats);
    checkValue("readdir", await call(fs.readdir, dir), v => Array.isArray(v) && v.includes("a.txt"));
    checkValue("realpath", await call(fs.realpath, file), v => typeof v === "string");
    checkValue("realpath.native", await call(fs.realpath.native, file), v => typeof v === "string");
    checkValue("glob", await call(fs.glob, "*.txt", { cwd: dir }), v => Array.isArray(v) && v.includes("a.txt"));
    const tmpArgs = await call(fs.mkdtemp, path.join(dir, "tmp-"));
    checkValue("mkdtemp", tmpArgs, v => typeof v === "string");

    // Directory handle operations preserve Node's arity.
    const opendirArgs = await call(fs.opendir, dir);
    checkValue("opendir", opendirArgs, v => v instanceof fs.Dir);
    const dirHandle = opendirArgs[1];
    checkValue("Dir.read", await call(cb => dirHandle.read(cb)), v => v !== null);
    checkVoid("Dir.close", await call(cb => dirHandle.close(cb)));

    // Descriptor operations: open/fstat keep 2 args; read/write/readv/writev keep 3; void ops keep 1.
    const openArgs = await call(fs.open, file, "r+");
    checkValue("open", openArgs, v => typeof v === "number");
    const fd = openArgs[1];
    checkValue("fstat", await call(fs.fstat, fd), v => v instanceof fs.Stats);
    checkVoid("fchmod", await call(fs.fchmod, fd, 0o666));
    checkVoid("fsync", await call(fs.fsync, fd));
    checkVoid("fdatasync", await call(fs.fdatasync, fd));

    const readBuf = Buffer.alloc(4);
    checkThree("read", await call(fs.read, fd, readBuf, 0, 4, 0), 4, readBuf);
    const writeBuf = Buffer.from("xy");
    checkThree("write", await call(fs.write, fd, writeBuf, 0, 2, 0), 2, writeBuf);
    const readVec = [Buffer.alloc(2)];
    checkThree("readv", await call(fs.readv, fd, readVec, 0), 2, readVec);
    const writeVec = [Buffer.from("z")];
    checkThree("writev", await call(fs.writev, fd, writeVec, 0), 1, writeVec);
    checkVoid("ftruncate", await call(fs.ftruncate, fd, 2));

    if (process.platform !== "win32") {
        const owner = fs.statSync(file);
        checkVoid("chown", await call(fs.chown, file, owner.uid, owner.gid));
        checkVoid("lchown", await call(fs.lchown, linkPath, owner.uid, owner.gid));
        checkVoid("fchown", await call(fs.fchown, fd, owner.uid, owner.gid));
        checkVoid("utimes", await call(fs.utimes, file, 1700000000, 1700000000));
        checkVoid("lutimes", await call(fs.lutimes, linkPath, 1700000000, 1700000000));
        checkVoid("futimes", await call(fs.futimes, fd, 1700000000, 1700000000));
        checkValue("statfs", await call(fs.statfs, dir), v => typeof v === "object" && v !== null);
    }

    checkVoid("close", await call(fs.close, fd));

    // Error callbacks receive only (error).
    checkError("access missing", await call(fs.access, missing));
    checkError("chmod missing", await call(fs.chmod, missing, 0o666));
    checkError("readFile missing buffer", await call(fs.readFile, missing));
    checkError("readFile missing utf8", await call(fs.readFile, missing, "utf8"));
    checkError("writeFile missing parent", await call(fs.writeFile, path.join(missing, "x"), "a"));

    // ReadFileContext error path when fsBinding.open is intercepted passes only (error).
    const binding = process.binding("fs");
    const originalOpen = binding.open;
    try {
        binding.open = (_p, _f, _m, req) => {
            // Pass an invalid descriptor so readFileAsync rejects inside ReadFileContext.read().
            req.oncomplete(null, 999999);
        };
        checkError("ReadFileContext error", await call(fs.readFile, file, "utf8"));
    } finally {
        binding.open = originalOpen;
    }

    // util.promisify continues to resolve void calls to undefined and value calls to their result.
    const writeFileP = util.promisify(fs.writeFile);
    const statP = util.promisify(fs.stat);
    check("promisify writeFile", (await writeFileP(file, "ok")) === undefined);
    check("promisify stat", (await statP(file)) instanceof fs.Stats);
} finally {
    fs.rmSync(dir, { recursive: true, force: true });
}

export default wrong.join("; ");
"#,
            "fs-callback-arity.mjs",
        )
        .unwrap();
    let Value::Str(wrong) = module.get("default").unwrap() else {
        panic!("the module exports a string");
    };
    assert_eq!(&*wrong, "");
}
