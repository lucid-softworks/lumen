use lumen_runtime::{Completion, Runtime};

/// Runs `script` with `dir`, a new directory, and `wrong`, which must stay empty.
fn check(name: &str, script: &str) {
    let dir = std::env::temp_dir().join(format!("lumen-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("target")).unwrap();
    std::fs::write(dir.join("file"), "x").unwrap();
    link_directory(&dir.join("target"), &dir.join("link"));
    let source = format!(
        r#"
        const fs = require("node:fs"), path = require("node:path");
        const dir = {dir:?}, file = path.join(dir, "file");
        const wrong = [];
        const same = (label, got, want) => {{
            if (String(got) !== String(want)) wrong.push(`${{label}}: got ${{got}}, want ${{want}}`);
        }};
        const code = (call) => {{ try {{ call(); }} catch (error) {{ return error.code; }} }};
        const finish = () => {{ if (wrong.length) throw Error(wrong.join("; ")); }};
        {script}
        "#
    );
    let result = Runtime::new().eval(&source).expect("source parses");
    remove_link(&dir.join("link"));
    std::fs::remove_dir_all(&dir).unwrap();
    if let Completion::Throw { name, message } = result {
        panic!("{name}: {message}");
    }
}

#[cfg(unix)]
fn link_directory(target: &std::path::Path, link: &std::path::Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[cfg(unix)]
fn remove_link(link: &std::path::Path) {
    std::fs::remove_file(link).unwrap();
}

/// Junctions need no privilege, unlike symbolic links.
#[cfg(windows)]
fn link_directory(target: &std::path::Path, link: &std::path::Path) {
    let output = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([link, target])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[cfg(windows)]
fn remove_link(link: &std::path::Path) {
    std::fs::remove_dir(link).unwrap();
}

#[test]
fn every_form_of_utimes_sets_both_times() {
    check(
        "fs-times",
        r#"
        const atime = 1600000000.5, mtime = 1700000000.25;
        const times = (name) => {
            const stat = fs.lstatSync(path.join(dir, name));
            return [stat.atimeMs, stat.mtimeMs];
        };
        const expected = [1600000000500, 1700000000250];
        const reset = () => fs.utimesSync(file, 1, 1);

        fs.utimesSync(file, atime, mtime);
        same("file", times("file"), expected);
        fs.utimesSync(path.join(dir, "link"), atime, mtime);
        same("target of the link", times("target"), expected);
        fs.lutimesSync(path.join(dir, "link"), 1000, 2000);
        same("link", times("link"), [1000000, 2000000]);
        same("target after lutimes", times("target"), expected);
        reset();
        const fd = fs.openSync(file, "r+");
        fs.futimesSync(fd, atime, mtime);
        same("descriptor", times("file"), expected);

        fs.chmodSync(file, 0o444);
        fs.utimesSync(file, 2, 3);
        same("read-only file", times("file"), [2000, 3000]);
        fs.chmodSync(file, 0o666);
        same("missing", code(() => fs.utimesSync(path.join(dir, "missing"), 1, 1)), "ENOENT");

        const callback = (name, ...args) => new Promise((resolve, reject) =>
            fs[name](...args, (error) => error ? reject(error) : resolve()));
        (async () => {
            for (const [label, call] of Object.entries({
                "utimes callback": () => callback("utimes", file, atime, mtime),
                "lutimes callback": () => callback("lutimes", file, atime, mtime),
                "futimes callback": () => callback("futimes", fd, atime, mtime),
                "promises.utimes": () => fs.promises.utimes(file, atime, mtime),
                "promises.lutimes": () => fs.promises.lutimes(file, atime, mtime),
                "FileHandle.utimes": async () => {
                    const handle = await fs.promises.open(file, "r+");
                    try { await handle.utimes(atime, mtime); } finally { await handle.close(); }
                },
            })) {
                reset();
                await call();
                same(label, times("file"), expected);
            }
            fs.closeSync(fd);
            finish();
        })();
        "#,
    );
}

#[test]
fn times_are_read_like_node() {
    check(
        "fs-time-values",
        r#"
        const set = (time) => {
            fs.utimesSync(file, 1, 1);
            fs.utimesSync(file, time, time);
            return fs.statSync(file).mtimeMs;
        };
        const isNow = (ms) => Math.abs(ms - Date.now()) < 60000;
        same("Date", set(new Date(1500000000123)), 1500000000123);
        same("Date before 1970", set(new Date(-5500)), -5500);
        same("string", set("1234567890.25"), 1234567890250);
        same("rounded up to a second", Math.round(set(1.9999999)), 2000);
        same("negative number", isNow(set(-5)), true);
        for (const time of ["Infinity", "-Infinity"]) same(time, isNow(set(time)), true);
        same("negative string", set("-5.5"), -5500);
        for (const time of [NaN, Infinity, "2001-02-03", null, undefined, {}, true]) {
            const invalid = "ERR_INVALID_ARG_TYPE";
            same(`utimesSync ${time}`, code(() => fs.utimesSync(file, time, 1)), invalid);
            same(`utimes ${time}`, code(() => fs.utimes(file, 1, time, () => {})), invalid);
            same(`futimes ${time}`, code(() => fs.futimes(1, time, 1, () => {})), invalid);
        }
        finish();
        "#,
    );
}

#[test]
fn statfs_describes_the_volume() {
    check(
        "fs-statfs",
        r#"
        const valid = (label, stat) => {
            same(label, stat.bsize > 0 && stat.blocks >= stat.bfree && stat.bfree >= stat.bavail
                && stat.bavail > 0 && typeof stat.type === "number", true);
        };
        valid("directory", fs.statfsSync(dir));
        valid("file", fs.statfsSync(file));
        same("size", fs.statfsSync(file).blocks, fs.statfsSync(dir).blocks);
        same("missing", code(() => fs.statfsSync(path.join(dir, "missing"))), "ENOENT");
        fs.promises.statfs(dir).then((stat) => { valid("promise", stat); finish(); });
        "#,
    );
}

/// Windows has no numeric owners, so Node accepts these calls and does nothing.
#[cfg(windows)]
#[test]
fn changing_the_owner_succeeds_on_windows() {
    check(
        "fs-owner",
        r#"
        const fd = fs.openSync(file, "r");
        fs.chownSync(file, 1, 1);
        fs.lchownSync(path.join(dir, "link"), 1, 1);
        fs.fchownSync(fd, 1, 1);
        const callback = (name, ...args) => new Promise((resolve, reject) =>
            fs[name](...args, 1, 1, (error) => error ? reject(error) : resolve()));
        (async () => {
            await callback("chown", file);
            await callback("lchown", file);
            await callback("fchown", fd);
            await fs.promises.chown(file, 1, 1);
            await fs.promises.lchown(file, 1, 1);
            fs.closeSync(fd);
        })();
        "#,
    );
}
