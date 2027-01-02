use lumen_runtime::Runtime;

/// Every way to reach a failed call gives an error with the fields and the text of Node.
#[test]
fn file_errors_have_the_fields_of_node() {
    let dir = std::env::temp_dir().join(format!("lumen-fs-error-fields-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("dir/inner")).unwrap();
    std::fs::write(dir.join("file"), "text").unwrap();
    let source = r#"
        import fs from "node:fs";
        import os from "node:os";
        import path from "node:path";
        const root = ROOT;
        const windows = process.platform === "win32";
        const windowsNumbers = {
            EBADF: 4083, EEXIST: 4075, EINVAL: 4071, EISDIR: 4068, ENOENT: 4058, ENOTDIR: 4052,
            ENOTEMPTY: 4051, EPERM: 4048,
        };
        const messages = {
            EBADF: "bad file descriptor", EEXIST: "file already exists", EINVAL: "invalid argument",
            EISDIR: "illegal operation on a directory", ENOENT: "no such file or directory",
            ENOTDIR: "not a directory", ENOTEMPTY: "directory not empty",
            EPERM: "operation not permitted",
        };
        const check = (label, error, code, syscall, file, dest) => {
            const number = windows ? windowsNumbers[code] : os.constants.errno[code];
            let message = `${code}: ${messages[code]}, ${syscall}`;
            if (file !== undefined) message += ` '${file}'`;
            if (dest !== undefined) message += ` -> '${dest}'`;
            const expected = JSON.stringify([code, -number, syscall, file, dest, message]);
            const found = JSON.stringify([error?.code, error?.errno, error?.syscall, error?.path, error?.dest, error?.message]);
            if (found !== expected) throw Error(`${label}: expected ${expected}, got ${found}`);
        };
        const sync = (label, run, ...expected) => {
            let error;
            try { run(); } catch (e) { error = e; }
            check(label, error, ...expected);
        };
        const file = path.join(root, "file"), dir = path.join(root, "dir");
        const missing = path.join(root, "missing"), deep = path.join(missing, "deep");
        const below = path.join(file, "below");

        sync("open", () => fs.openSync(missing), "ENOENT", "open", missing);
        sync("open below a file", () => fs.openSync(below), windows ? "ENOENT" : "ENOTDIR", "open", below);
        sync("open for writing", () => fs.openSync(dir, "w"), "EISDIR", "open", dir);
        sync("exclusive open", () => fs.openSync(file, "wx"), "EEXIST", "open", file);
        sync("read", () => fs.readFileSync(missing), "ENOENT", "open", missing);
        sync("read a directory", () => fs.readFileSync(dir), "EISDIR", "read");
        sync("write", () => fs.writeFileSync(deep, ""), "ENOENT", "open", deep);
        sync("write to a directory", () => fs.writeFileSync(dir, ""), "EISDIR", "open", dir);
        sync("append", () => fs.appendFileSync(deep, ""), "ENOENT", "open", deep);
        sync("truncate", () => fs.truncateSync(missing), "ENOENT", "open", missing);
        sync("unlink", () => fs.unlinkSync(missing), "ENOENT", "unlink", missing);
        sync("readdir", () => fs.readdirSync(missing), "ENOENT", "scandir", missing);
        sync("readdir of a file", () => fs.readdirSync(file), "ENOTDIR", "scandir", file);
        sync("rmdir", () => fs.rmdirSync(dir), "ENOTEMPTY", "rmdir", dir);
        sync("mkdir", () => fs.mkdirSync(dir), "EEXIST", "mkdir", dir);
        sync("stat", () => fs.statSync(missing), "ENOENT", "stat", missing);
        sync("readlink", () => fs.readlinkSync(file), "EINVAL", "readlink", file);
        sync("rename", () => fs.renameSync(missing, deep), "ENOENT", "rename", missing, deep);
        sync("link", () => fs.linkSync(file, file), "EEXIST", "link", file, file);
        const template = path.join(missing, "x-");
        sync("mkdtemp", () => fs.mkdtempSync(template), "ENOENT", "mkdtemp", `${template}XXXXXX`);
        if (windows) {
            sync("unlink a directory", () => fs.unlinkSync(dir), "EPERM", "unlink", dir);
            // The error shows the full path for a relative one, and one kind of separator.
            const shown = path.resolve("lumen-missing", "file");
            sync("relative", () => fs.statSync("lumen-missing/file"), "ENOENT", "stat", shown);
            sync("bad name", () => fs.openSync(path.join(root, "a<b")), "ENOENT", "open", path.join(root, "a<b"));
        }

        const buffer = Buffer.alloc(1);
        const closed = fs.openSync(file);
        fs.closeSync(closed);
        for (const fd of [closed, 9999]) {
            sync("read fd", () => fs.readSync(fd, buffer), "EBADF", "read");
            sync("read all of fd", () => fs.readFileSync(fd), "EBADF", "fstat");
            sync("read all of fd as hex", () => fs.readFileSync(fd, "hex"), "EBADF", "fstat");
            sync("read all of fd as text", () => fs.readFileSync(fd, "utf8"), "EBADF", "read");
            sync("write fd", () => fs.writeSync(fd, buffer), "EBADF", "write");
            sync("fstat", () => fs.fstatSync(fd), "EBADF", "fstat");
            sync("fsync", () => fs.fsyncSync(fd), "EBADF", "fsync");
            sync("fdatasync", () => fs.fdatasyncSync(fd), "EBADF", "fdatasync");
            sync("ftruncate", () => fs.ftruncateSync(fd, 0), "EBADF", "ftruncate");
            sync("close", () => fs.closeSync(fd), "EBADF", "close");
        }
        const reader = fs.openSync(file, "r");
        sync("write to a reader", () => fs.writeSync(reader, buffer), "EBADF", "write");
        fs.closeSync(reader);
        const writer = fs.openSync(path.join(root, "written"), "w");
        sync("read from a writer", () => fs.readSync(writer, buffer), "EBADF", "read");
        sync("read all of a writer", () => fs.readFileSync(writer), "EBADF", "read");
        fs.closeSync(writer);

        const rejected = (promise) => promise.then(() => undefined, (error) => error);
        const called = (name, ...args) => new Promise((resolve) => fs[name](...args, resolve));
        const emitted = (stream) => new Promise((resolve) => stream.on("error", resolve));
        check("promise open", await rejected(fs.promises.open(missing)), "ENOENT", "open", missing);
        check("promise read", await rejected(fs.promises.readFile(dir)), "EISDIR", "read");
        check("promise write", await rejected(fs.promises.writeFile(dir, "")), "EISDIR", "open", dir);
        check("callback open", await called("open", dir, "w"), "EISDIR", "open", dir);
        check("callback read", await called("read", 9999, buffer, 0, 1, 0), "EBADF", "read");
        check("callback close", await called("close", 9999), "EBADF", "close");
        check("read stream", await emitted(fs.createReadStream(missing)), "ENOENT", "open", missing);
        check("write stream", await emitted(fs.createWriteStream(dir)), "EISDIR", "open", dir);
    "#
    .replace("ROOT", &format!("{:?}", dir.to_string_lossy()));
    let mut runtime = Runtime::new();
    let result = runtime.eval_module(&source, "fs_error_fields.mjs");
    std::fs::remove_dir_all(&dir).unwrap();
    result.unwrap();
}
