import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const variants = {
  sync: (src, dest, options) => fs.cpSync(src, dest, options),
  callback: (src, dest, options) => new Promise((resolve, reject) => {
    fs.cp(src, dest, options, (error) => error ? reject(error) : resolve());
  }),
  promise: (src, dest, options) => fs.promises.cp(src, dest, options),
};

const read = (file) => fs.readFileSync(file, "utf8");
const write = (file, text) => fs.writeFileSync(file, text);
async function rejectsCopy(action, code, errno) {
  let actual;
  try { await action(); }
  catch (error) { actual = error; }
  assert.equal(actual?.code, code);
  if (errno !== undefined) {
    assert.equal(actual.errno, errno);
    assert.equal(actual.syscall, "cp");
  }
}

async function options(copy, variant, src, dest, file) {
  for (const key of ["force", "dereference", "recursive", "errorOnExist",
                     "preserveTimestamps", "verbatimSymlinks"]) {
    for (const value of [undefined, null, "false", 0]) {
      write(dest, "old");
      let filterCalls = 0;
      await rejectsCopy(
        () => copy(src, dest, { [key]: value, filter() { filterCalls++; return true; } }),
        "ERR_INVALID_ARG_TYPE"
      );
      assert.equal(filterCalls, 0);
      assert.equal(read(src), "new");
      assert.equal(read(dest), "old");
    }
  }
  let pairFilterCalls = 0;
  await rejectsCopy(
    () => copy(src, dest, {
      dereference: true,
      verbatimSymlinks: true,
      filter() { pairFilterCalls++; return true; },
    }),
    "ERR_INCOMPATIBLE_OPTION_PAIR"
  );
  assert.equal(pairFilterCalls, 0);
  assert.equal(read(src), "new");
  assert.equal(read(dest), "old");

  for (const filter of [null, "true", false, 0]) {
    await rejectsCopy(() => copy(src, dest, { filter }), "ERR_INVALID_ARG_TYPE");
    assert.equal(read(src), "new");
    assert.equal(read(dest), "old");
  }
  for (const [mode, code] of [
    [8, "ERR_OUT_OF_RANGE"],
    [1.5, "ERR_OUT_OF_RANGE"],
    ["1", "ERR_INVALID_ARG_TYPE"],
  ]) {
    await rejectsCopy(() => copy(src, dest, { mode }), code);
    assert.equal(read(dest), "old");
  }

  // No force key is different from an own force key whose value is undefined.
  await copy(src, dest, { errorOnExist: true });
  assert.equal(read(dest), "new");
  write(dest, "old");
  await copy(src, dest, Object.create({ force: undefined }));
  assert.equal(read(dest), "new");
  write(dest, "old");
  await copy(src, dest, { force: false });
  assert.equal(read(dest), "old");
  await rejectsCopy(
    () => copy(src, dest, { force: false, errorOnExist: true }),
    "ERR_FS_CP_EEXIST", os.constants.errno.EEXIST
  );
  assert.equal(read(dest), "old");
  const dir = file("empty");
  fs.mkdirSync(dir);
  await rejectsCopy(
    () => copy(dir, file("not-copied")),
    "ERR_FS_EISDIR", variant === "sync" ? undefined : os.constants.errno.EISDIR
  );
  assert.equal(fs.existsSync(file("not-copied")), false);

  let reads = 0;
  const mutable = {
    get force() { reads++; return false; },
    filter() {
      Object.defineProperty(mutable, "force", { value: true });
      return true;
    },
  };
  await copy(src, dest, mutable);
  assert.equal(read(dest), "old");
  assert.equal(reads, 1);

  for (const [url, code] of [
    [new URL("https://example.invalid"), "ERR_INVALID_URL_SCHEME"],
    [new URL("file:///tmp/a%2Fb"), "ERR_INVALID_FILE_URL_PATH"],
  ]) {
    for (const [from, to] of [[url, dest], [src, url]]) {
      if (variant === "callback") {
        assert.throws(() => fs.cp(from, to, () => {
          throw new Error("callback invoked for malformed URL");
        }), { code });
      } else {
        await rejectsCopy(() => copy(from, to), code);
      }
      assert.equal(read(src), "new");
      assert.equal(read(dest), "old");
    }
  }

  if (variant === "callback") {
    let ran = false;
    assert.throws(
      () => fs.cp(src, dest, { force: undefined }, () => { ran = true; }),
      { code: "ERR_INVALID_ARG_TYPE" }
    );
    assert.throws(() => fs.cp(src, dest), { code: "ERR_INVALID_ARG_TYPE" });
    assert.equal(ran, false);
    assert.equal(read(dest), "old");
  }
}

async function identity(copy, variant, src, dest, file) {
  const errno = variant === "sync" ? undefined : os.constants.errno.EINVAL;
  for (const opts of [{}, { force: false }, { force: false, errorOnExist: true }]) {
    await rejectsCopy(() => copy(src, src, opts), "ERR_FS_CP_EINVAL", errno);
    assert.equal(read(src), "new");
  }
  await copy(src, src, { filter: () => false });
  assert.equal(read(src), "new");
  await copy(file("missing"), dest, { filter: () => false });
  assert.equal(fs.existsSync(dest), false);

  const directory = file("directory");
  fs.mkdirSync(directory);
  const subdir = path.join(directory, "child");
  await rejectsCopy(() => copy(directory, subdir, { recursive: true }), "ERR_FS_CP_EINVAL", errno);
  assert.equal(fs.existsSync(subdir), false);

  // A relative parent is not the working directory's ancestor after
  // dirname("..") returns ".". Keep the relative sibling copy legal.
  write(path.join(directory, "child.txt"), "relative sibling");
  const cwd = process.cwd();
  try {
    process.chdir(directory);
    await copy(".", "../backup", { recursive: true });
    assert.equal(read("../backup/child.txt"), "relative sibling");
    await rejectsCopy(() => copy(".", "./nested", { recursive: true }), "ERR_FS_CP_EINVAL", errno);
    assert.equal(fs.existsSync("./nested"), false);
  } finally {
    process.chdir(cwd);
  }

  if (process.platform === "win32") return;
  const hard = file("same-inode");
  fs.linkSync(src, hard);
  await rejectsCopy(() => copy(src, hard), "ERR_FS_CP_EINVAL", errno);
  assert.equal(read(src), "new");
  assert.equal(read(hard), "new");

  const link = file("source-link");
  fs.symlinkSync(src, link);
  await rejectsCopy(() => copy(src, link, { dereference: true }), "ERR_FS_CP_EINVAL", errno);
  assert.equal(fs.readlinkSync(link), src);
  assert.equal(read(src), "new");
  if (variant === "sync") {
    await rejectsCopy(() => copy(src, link), "ERR_FS_CP_EINVAL");
    assert.equal(fs.readlinkSync(link), src);
  } else {
    await copy(src, link);
    assert.equal(fs.lstatSync(link).isSymbolicLink(), false);
    assert.equal(read(link), "new");
  }
  assert.equal(read(src), "new");

  const linkToDest = file("link-to-dest");
  write(dest, "must survive");
  fs.symlinkSync(dest, linkToDest);
  await rejectsCopy(
    () => copy(linkToDest, dest),
    variant === "sync" ? "ERR_FS_CP_EINVAL" : "EEXIST"
  );
  assert.equal(fs.lstatSync(dest).isSymbolicLink(), false);
  assert.equal(read(dest), "must survive");
  assert.equal(read(linkToDest), "must survive");

  const alias = file("directory-alias");
  fs.symlinkSync(directory, alias);
  const aliasChild = path.join(alias, "child");
  await rejectsCopy(() => copy(directory, aliasChild, { recursive: true }), "ERR_FS_CP_EINVAL", errno);
  assert.equal(fs.existsSync(subdir), false);
}

async function replace(copy, _variant, src, dest, file) {
  const target = file("original");
  write(target, "precious");

  for (const link of [fs.symlinkSync, fs.linkSync]) {
    link(target, dest);
    await copy(src, dest);
    assert.equal(fs.lstatSync(dest).isSymbolicLink(), false);
    assert.equal(read(dest), "new");
    assert.equal(read(target), "precious");
    fs.unlinkSync(dest);
  }

  const missing = file("missing");
  fs.symlinkSync(missing, dest);
  await copy(src, dest, { force: false });
  assert.equal(fs.readlinkSync(dest), missing);
  assert.equal(fs.existsSync(missing), false);
  await copy(src, dest, { mode: fs.constants.COPYFILE_EXCL });
  assert.equal(fs.lstatSync(dest).isSymbolicLink(), false);
  assert.equal(read(dest), "new");
  assert.equal(fs.existsSync(missing), false);
  fs.unlinkSync(dest);

  fs.symlinkSync(missing, dest);
  await copy(src, dest, { dereference: true });
  assert.equal(fs.readlinkSync(dest), missing);
  assert.equal(read(missing), "new");
  fs.unlinkSync(dest);

  fs.writeFileSync(dest, "old", { mode: 0o444 });
  await copy(src, dest);
  assert.equal(read(dest), "new");
  assert.equal(fs.statSync(dest).mode & 0o777, fs.statSync(src).mode & 0o777);
  fs.unlinkSync(dest);

  write(dest, "protect");
  await rejectsCopy(() => copy(file("does-not-exist"), dest), "ENOENT");
  assert.equal(read(dest), "protect");

  // The recursive path must apply the same overwrite policy as direct copies.
  // A filter exercises the same traversal across Node's async and sync APIs.
  const from = file("from"), to = file("to");
  fs.mkdirSync(from);
  fs.mkdirSync(to);
  write(path.join(from, "child"), "new child");
  fs.linkSync(target, path.join(to, "child"));
  await copy(from, to, { recursive: true, filter: () => true });
  assert.equal(read(path.join(to, "child")), "new child");
  assert.equal(read(target), "precious");
}

async function special(copy, variant, _src, dest, file) {
  const pipe = file("pipe");
  const create = spawnSync("mkfifo", [pipe]);
  assert.equal(create.status, 0);
  write(dest, "must survive");
  await rejectsCopy(
    () => copy(pipe, dest), "ERR_FS_CP_FIFO_PIPE",
    variant === "sync" ? undefined : os.constants.errno.EINVAL
  );
  assert.equal(read(dest), "must survive");
}

const run = { options, identity, replace, special }[process.argv[2]];
for (const [variant, copy] of Object.entries(variants)) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "lumen-cp-"));
  try {
    const file = (name) => path.join(root, name);
    const src = file("src");
    write(src, "new");
    await run(copy, variant, src, file("dest"), file);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
}
console.log("passed");
