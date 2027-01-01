use std::{fs, process::Command};

fn run(name: &str, script: &str) {
    let root = std::env::temp_dir().join(format!("lumen-{name}-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("main.mjs"), script).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.mjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "done");
}

#[test]
fn copy_file_excl_never_replaces_the_destination() {
    run(
        "copy-excl",
        r#"
        import fs from "node:fs";
        import path from "node:path";
        const { COPYFILE_EXCL, COPYFILE_FICLONE } = fs.constants;
        fs.writeFileSync("src", "new");
        fs.mkdirSync("dir");
        // Node shows full paths on Windows, and the paths as given elsewhere.
        const shown = (file) => process.platform === "win32" ? path.resolve(file) : file;
        const variants = {
          sync: (...args) => fs.copyFileSync(...args),
          callback: (...args) => new Promise((resolve, reject) =>
            fs.copyFile(...args, (err) => err ? reject(err) : resolve())),
          promise: (...args) => fs.promises.copyFile(...args),
        };
        for (const [name, copyFile] of Object.entries(variants)) {
          for (const mode of [COPYFILE_EXCL, COPYFILE_EXCL | COPYFILE_FICLONE]) {
            const fails = async (src, dest, code) => {
              let err;
              try { await copyFile(src, dest, mode); } catch (e) { err = e; }
              if (err?.code !== code || err.syscall !== "copyfile" || err.path !== shown(src) || err.dest !== shown(dest))
                throw Error(`${name} ${mode} ${src} ${dest}: ${err?.code} ${err?.syscall} ${err?.path} ${err?.dest}`);
            };
            fs.writeFileSync("old", "precious");
            await fails("src", "old", "EEXIST");
            // The Windows system call may report these two differently.
            if (process.platform !== "win32") {
              await fails("src", "src", "EEXIST");
              await fails("src", "dir", "EEXIST");
            }
            await fails("missing", "old", "ENOENT");
            await fails("missing", "fresh", "ENOENT");
            if (fs.readFileSync("old", "utf8") !== "precious") throw Error(`${name}: old replaced`);
            if (fs.readFileSync("src", "utf8") !== "new") throw Error(`${name}: source changed`);
            if (fs.existsSync("fresh")) throw Error(`${name}: failed copy left a file`);
            await copyFile("src", "fresh", mode);
            if (fs.readFileSync("fresh", "utf8") !== "new") throw Error(`${name}: not copied`);
            fs.unlinkSync("fresh");
          }
          for (const mode of [undefined, null, 0, COPYFILE_FICLONE]) {
            fs.writeFileSync("old", "precious");
            await copyFile("src", "old", mode);
            if (fs.readFileSync("old", "utf8") !== "new") throw Error(`${name} ${mode}: not replaced`);
          }
        }
        console.log("done");
        "#,
    );
}

#[cfg(unix)]
#[test]
fn copy_file_excl_rejects_symlinks_and_keeps_the_source_mode() {
    run(
        "copy-excl-unix",
        r#"
        import fs from "node:fs";
        const { COPYFILE_EXCL } = fs.constants;
        fs.writeFileSync("src", "new");
        fs.writeFileSync("target", "precious");
        fs.symlinkSync("target", "link");
        fs.symlinkSync("absent", "dangling");
        for (const dest of ["link", "dangling"]) {
          let err;
          try { fs.copyFileSync("src", dest, COPYFILE_EXCL); } catch (e) { err = e; }
          if (err?.code !== "EEXIST" || !(err.errno < 0)) throw Error(`${dest}: ${err?.code} ${err?.errno}`);
        }
        if (fs.readFileSync("target", "utf8") !== "precious") throw Error("wrote through the link");
        if (fs.existsSync("absent")) throw Error("created the target of a dangling link");
        for (const mode of [0o444, 0o640, 0o755]) {
          fs.chmodSync("src", mode);
          fs.copyFileSync("src", "copy", COPYFILE_EXCL);
          const actual = fs.statSync("copy").mode & 0o777;
          if (actual !== mode) throw Error(`mode ${actual.toString(8)}, not ${mode.toString(8)}`);
          fs.unlinkSync("copy");
        }
        fs.mkdirSync("dir");
        for (const mode of [0, COPYFILE_EXCL]) {
          let err;
          try { fs.copyFileSync("dir", "copy", mode); } catch (e) { err = e; }
          if (err?.code !== "EISDIR") throw Error(`directory ${mode}: ${err?.code}`);
          if (fs.existsSync("copy")) throw Error("failed copy left a file");
        }
        console.log("done");
        "#,
    );
}

#[test]
fn copy_file_rejects_invalid_modes_before_copying() {
    run(
        "copy-mode",
        r#"
        import fs from "node:fs";
        fs.writeFileSync("src", "new");
        fs.writeFileSync("old", "precious");
        const cases = [
          ["1", "ERR_INVALID_ARG_TYPE"], [true, "ERR_INVALID_ARG_TYPE"],
          [{}, "ERR_INVALID_ARG_TYPE"], [1n, "ERR_INVALID_ARG_TYPE"],
          [8, "ERR_OUT_OF_RANGE"], [-1, "ERR_OUT_OF_RANGE"],
          [NaN, "ERR_OUT_OF_RANGE"], [2 ** 32 + 1, "ERR_OUT_OF_RANGE"],
        ];
        let callbacks = 0;
        for (const [mode, code] of cases) {
          const throws = (label, copy) => {
            let err;
            try { copy(); } catch (e) { err = e; }
            if (err?.code !== code) throw Error(`${label} ${String(mode)}: ${err?.code}`);
          };
          throws("sync", () => fs.copyFileSync("src", "old", mode));
          throws("callback", () => fs.copyFile("src", "old", mode, () => { callbacks++; }));
          const err = await fs.promises.copyFile("src", "old", mode).then(() => {}, (e) => e);
          if (err?.code !== code) throw Error(`promise ${String(mode)}: ${err?.code}`);
        }
        await new Promise((resolve) => setTimeout(resolve, 1));
        if (callbacks) throw Error("callback ran for an invalid mode");
        if (fs.readFileSync("old", "utf8") !== "precious") throw Error("old replaced");
        // Fractions are truncated, so 1.5 still means COPYFILE_EXCL.
        let err;
        try { fs.copyFileSync("src", "old", 1.5); } catch (e) { err = e; }
        if (err?.code !== "EEXIST") throw Error(`1.5: ${err?.code}`);
        // Scripts can replace Math methods.
        err = undefined;
        Math.trunc = () => 0;
        try { fs.copyFileSync("src", "old", 1); } catch (e) { err = e; }
        if (err?.code !== "EEXIST") throw Error(`patched Math: ${err?.code}`);
        console.log("done");
        "#,
    );
}

#[test]
fn cp_force_still_replaces_files_with_copyfile_excl() {
    run(
        "cp-excl",
        r#"
        import fs from "node:fs";
        const mode = fs.constants.COPYFILE_EXCL;
        fs.mkdirSync("src");
        fs.writeFileSync("src/file", "new");
        const variants = {
          sync: (...args) => fs.cpSync(...args),
          callback: (...args) => new Promise((resolve, reject) =>
            fs.cp(...args, (err) => err ? reject(err) : resolve())),
          promise: (...args) => fs.promises.cp(...args),
        };
        for (const [name, cp] of Object.entries(variants)) {
          for (const [options, expected] of [[{}, "new"], [{ force: true }, "new"], [{ force: false }, "precious"]]) {
            fs.rmSync("dest", { recursive: true, force: true });
            fs.mkdirSync("dest");
            fs.writeFileSync("dest/file", "precious");
            await cp("src", "dest", { recursive: true, mode, ...options });
            const actual = fs.readFileSync("dest/file", "utf8");
            if (actual !== expected) throw Error(`${name} ${JSON.stringify(options)}: ${actual}`);
          }
        }
        console.log("done");
        "#,
    );
}

#[test]
fn cp_checks_the_mode_before_anything_else() {
    run(
        "cp-mode",
        r#"
        import fs from "node:fs";
        fs.writeFileSync("src", "new");
        let callbacks = 0;
        for (const [mode, code] of [
          ["1", "ERR_INVALID_ARG_TYPE"], [true, "ERR_INVALID_ARG_TYPE"],
          [8, "ERR_OUT_OF_RANGE"], [-1, "ERR_OUT_OF_RANGE"],
          [1.5, "ERR_OUT_OF_RANGE"], [NaN, "ERR_OUT_OF_RANGE"],
        ]) {
          for (const [label, src, options] of [
            ["plain", "src", { mode }],
            ["filtered out", "src", { mode, filter: () => false }],
            ["missing source", "missing", { mode }],
          ]) {
            const check = (form, err) => {
              if (err?.code !== code) throw Error(`${form} ${label} ${mode}: ${err?.code}`);
              if (fs.existsSync("dest")) throw Error(`${form} ${label} ${mode}: copied`);
            };
            let err;
            try { fs.cpSync(src, "dest", options); } catch (e) { err = e; }
            check("sync", err);
            err = undefined;
            try { fs.cp(src, "dest", options, () => { callbacks++; }); } catch (e) { err = e; }
            check("callback", err);
            check("promise", await fs.promises.cp(src, "dest", options).then(() => {}, (e) => e));
          }
        }
        await new Promise((resolve) => setTimeout(resolve, 1));
        if (callbacks) throw Error("callback ran for an invalid mode");
        for (const mode of [undefined, null, 0]) {
          fs.cpSync("src", "dest", { mode });
          fs.unlinkSync("dest");
        }
        console.log("done");
        "#,
    );
}

#[cfg(unix)]
#[test]
fn copying_a_file_onto_itself_keeps_its_contents() {
    run(
        "copy-self",
        r#"
        import fs from "node:fs";
        import path from "node:path";
        fs.writeFileSync("file", "data");
        fs.symlinkSync("file", "link");
        fs.linkSync("file", "hard");
        const variants = {
          sync: (...args) => fs.copyFileSync(...args),
          callback: (...args) => new Promise((resolve, reject) =>
            fs.copyFile(...args, (err) => err ? reject(err) : resolve())),
          promise: (...args) => fs.promises.copyFile(...args),
        };
        const failures = [];
        for (const [name, copyFile] of Object.entries(variants)) {
          for (const [src, dest] of [
            ["file", "file"], ["file", "./file"], ["file", path.resolve("file")],
            ["file", "link"], ["link", "file"], ["file", "hard"],
          ]) {
            await copyFile(src, dest);
            if (fs.readFileSync("file", "utf8") !== "data") failures.push(`${name} ${src} ${dest}`);
            fs.writeFileSync("file", "data");
          }
        }
        if (failures.length) throw Error(`emptied: ${failures.join(", ")}`);
        console.log("done");
        "#,
    );
}

#[cfg(unix)]
#[test]
fn exclusive_copies_do_not_reopen_the_destination() {
    use std::os::unix::{
        fs::{chown, MetadataExt, PermissionsExt},
        process::CommandExt,
    };

    let root = std::env::temp_dir().join(format!("lumen-copy-umask-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    let mut program = std::path::PathBuf::from(env!("CARGO_BIN_EXE_lumen-cli"));
    let as_root = fs::metadata(&root).unwrap().uid() == 0;
    if as_root {
        // Root ignores file permissions, so run as another user, who may not reach `target`.
        let copy = root.join("lumen-cli");
        fs::copy(&program, &copy).unwrap();
        program = copy;
        chown(&root, Some(65534), Some(65534)).unwrap();
    }
    let mut command = Command::new(program);
    command.current_dir(&root).args([
        "-e",
        r#"
        const fs = require("node:fs");
        fs.writeFileSync("src", "new");
        fs.chmodSync("src", 0o640);
        process.umask(0o277);
        fs.copyFileSync("src", "copy", fs.constants.COPYFILE_EXCL);
        const mode = (fs.statSync("copy").mode & 0o777).toString(8);
        console.log(process.getuid() !== 0, fs.readFileSync("copy", "utf8"), mode);
        "#,
    ]);
    if as_root {
        command.uid(65534).gid(65534);
    }
    let output = command.output().unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "true new 640"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn copying_a_named_pipe_opens_it_once() {
    use std::time::{Duration, Instant};

    for mode in ["0", "fs.constants.COPYFILE_EXCL"] {
        let root = std::env::temp_dir().join(format!("lumen-copy-pipe-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let made = Command::new("mkfifo").arg(root.join("pipe")).status();
        assert!(made.unwrap().success());
        let mut writer = Command::new("sh")
            .current_dir(&root)
            .args(["-c", "echo hi 2>&- > pipe"])
            .spawn()
            .unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
            .current_dir(&root)
            .args([
                "-e",
                &format!("const fs = require('node:fs'); fs.copyFileSync('pipe', 'copy', {mode})"),
            ])
            .spawn()
            .unwrap();
        let start = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break Some(status);
            }
            if start.elapsed() > Duration::from_secs(20) {
                child.kill().unwrap();
                child.wait().unwrap();
                break None;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let _ = writer.kill();
        writer.wait().unwrap();
        let copy = fs::read_to_string(root.join("copy"));
        fs::remove_dir_all(root).unwrap();
        let status = status.unwrap_or_else(|| panic!("mode {mode}: hung"));
        assert!(status.success(), "mode {mode}: {status}");
        // Node takes the size from stat, which is zero for a pipe.
        assert_eq!(copy.unwrap(), "", "mode {mode}");
    }
}

// macOS uses the system copy for ordinary copies, which has no cleanup.
#[cfg(target_os = "linux")]
#[test]
fn failed_copies_leave_no_partial_file() {
    let root = std::env::temp_dir().join(format!("lumen-copy-partial-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("large"), vec![b'a'; 1 << 20]).unwrap();
    fs::write(
        root.join("main.cjs"),
        r#"
        const fs = require("node:fs");
        const { COPYFILE_EXCL } = fs.constants;
        fs.mkdirSync("dir");
        const fails = (src, dest, mode) => {
          try { fs.copyFileSync(src, dest, mode); } catch { return; }
          throw Error(`${src} ${dest} ${mode}: copied`);
        };
        for (const mode of [0, COPYFILE_EXCL]) {
          fails("large", "fresh", mode);
          if (fs.existsSync("fresh")) throw Error(`mode ${mode}: partial new file`);
        }
        fs.writeFileSync("old", "precious");
        fails("dir", "old", 0);
        fails("large", "old", COPYFILE_EXCL);
        if (fs.readFileSync("old", "utf8") !== "precious") throw Error("lost an untouched file");
        fails("large", "old", 0);
        if (fs.existsSync("old")) throw Error("partial old file");
        console.log("done");
        "#,
    )
    .unwrap();
    // A file size limit makes the write fail partway without needing a full disk.
    let output = Command::new("sh")
        .current_dir(&root)
        .args(["-c", "trap '' XFSZ; ulimit -f 64; exec \"$0\" main.cjs"])
        .arg(env!("CARGO_BIN_EXE_lumen-cli"))
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "done");
}
