use std::fs;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn run_fixture(name: &str, source: &str, fifo: bool) {
    let root = std::env::temp_dir().join(format!("lumen-{name}-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    if fifo {
        assert!(Command::new("mkfifo")
            .arg(root.join("pipe"))
            .status()
            .unwrap()
            .success());
    }
    fs::write(root.join("test.mjs"), source).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .arg("test.mjs")
        .current_dir(&root)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A regression that blocks the VM on a FIFO cannot run its own timeout.
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(20) {
            let _ = child.kill();
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"ok\n", "{output:?}");
}

#[test]
#[cfg(unix)]
fn timers_can_supply_the_other_end_of_blocked_io() {
    // Each operation needs the timer to run before it can finish. There is no
    // latency threshold or dependence on how fast a cached file can be read.
    run_fixture(
        "fs-worker-fifo",
        r#"
        import fs from "node:fs";
        const send = () => setTimeout(() => fs.writeFileSync("pipe", "x"), 10);
        send();
        if (await fs.promises.readFile("pipe", "utf8") !== "x") throw Error("promise read");
        send();
        const text = await new Promise((resolve, reject) =>
          fs.readFile("pipe", "utf8", (e, value) => e ? reject(e) : resolve(value)));
        if (text !== "x") throw Error("callback read");
        const handle = await fs.promises.open("pipe", "r+");
        send();
        const result = await handle.read(Buffer.alloc(1));
        if (result.bytesRead !== 1 || result.buffer.toString() !== "x") throw Error("handle read");
        await handle.close();
        let reader;
        setTimeout(() => { reader = fs.openSync("pipe", "r"); }, 10);
        await fs.promises.writeFile("pipe", "ok");
        if (fs.readFileSync(reader, "utf8") !== "ok") throw Error("promise write");
        fs.closeSync(reader);
        console.log("ok");
    "#,
        true,
    );
}

#[test]
fn worker_results_preserve_buffers_positions_and_error_paths() {
    run_fixture(
        "fs-worker-results",
        r#"
        import fs from "node:fs";
        const fsp = fs.promises;
        const h = await fsp.open("file", "w+");
        const chunks = [Buffer.from("ab"), Buffer.from("cd")];
        const written = await h.writev(chunks);
        if (written.buffers !== chunks || written.bytesWritten !== 4) throw Error("writev");
        const views = [Buffer.alloc(1), Buffer.alloc(2)];
        const read = await h.readv(views, 1);
        if (read.buffers !== views || read.bytesRead !== 3 || Buffer.concat(views).toString() !== "bcd")
          throw Error("readv");
        await h.writeFile("e");
        await h.sync();
        await h.datasync();
        if ((await h.stat({ bigint: true })).size !== 5n) throw Error("stat");
        await h.truncate(4);
        await h.close();
        await h.close();
        const fd = await new Promise((r, j) => fs.open("file", "r", (e, fd) => e ? j(e) : r(fd)));
        const buf = Buffer.alloc(4, 46);
        await new Promise((r, j) => fs.read(fd, buf, 1, 2, 1, (e, n, out) => {
          if (e) return j(e);
          if (n !== 2 || out !== buf || buf.toString() !== ".bc.") return j(Error("callback view"));
          r();
        }));
        const pending = fsp.readFile(fd, "utf8");
        fs.closeSync(fd);
        if (await pending !== "abcd") throw Error("pending read lost its descriptor");
        let error;
        try { await fsp.rename("missing", "target"); } catch (e) { error = e; }
        if (error?.code !== "ENOENT" || error.path !== "missing" || error.dest !== "target")
          throw Error("rename error");
        console.log("ok");
    "#,
        false,
    );
}

#[test]
fn directory_walks_preserve_nested_matches_and_async_filters() {
    run_fixture(
        "fs-worker-walk",
        r#"
        import fs from "node:fs";
        const fsp = fs.promises;
        await fsp.mkdir("src/sub", { recursive: true });
        await fsp.writeFile("src/sub/keep", "yes");
        await fsp.writeFile("src/sub/skip", "no");
        await fsp.cp("src", "dest", {
          recursive: true, filter: async name => !name.endsWith("skip")
        });
        const options = { cwd: "dest" };
        const glob = await new Promise((resolve, reject) =>
          fs.glob("**/*", options, (e, entries) => e ? reject(e) : resolve(entries)));
        const matches = [];
        for await (const name of fsp.glob("**/*", options)) matches.push(name);
        for (const names of [glob, matches, fs.globSync("**/*", options)]) {
          if (names.join() !== "sub,sub/keep") throw Error("wrong matches " + names);
        }
        if (await fsp.readFile("dest/sub/keep", "utf8") !== "yes") throw Error("copy");
        console.log("ok");
    "#,
        false,
    );
}
