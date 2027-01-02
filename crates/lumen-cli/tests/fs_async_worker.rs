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
        import path from "node:path";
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
        // Node shows full paths on Windows, and the paths as given elsewhere.
        const shown = (file) => process.platform === "win32" ? path.resolve(file) : file;
        if (error?.code !== "ENOENT" || error.path !== shown("missing") || error.dest !== shown("target"))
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

#[test]
#[cfg(unix)]
fn stream_workers_allow_timers_to_unblock_fifo_io() {
    run_fixture(
        "fs-stream-fifo",
        r#"
        import fs from "node:fs";
        const fd = fs.openSync("pipe", "r+");
        const input = fs.createReadStream(null, { fd, end: 0 });
        let text = "";
        input.on("ready", () => setTimeout(() => fs.writeSync(fd, "x"), 10));
        input.on("data", chunk => { text += chunk.toString(); });
        await new Promise(resolve => input.once("close", resolve));
        if (text !== "x") throw Error("blocked read");
        fs.closeSync(fd);

        let reader;
        setTimeout(() => { reader = fs.openSync("pipe", "r"); }, 10);
        const output = fs.createWriteStream("pipe");
        await new Promise(resolve => output.once("close", resolve).end("y"));
        if (fs.readFileSync(reader, "utf8") !== "y") throw Error("blocked open");
        fs.closeSync(reader);

        // Exceed the pipe capacity. Cancellation must wait for the dispatched
        // write, while the queued write and end callbacks settle exactly once.
        const peer = fs.openSync("pipe", "r+");
        const blocked = fs.createWriteStream(null, { fd: peer });
        const events = [];
        const canceled = err => events.push(err?.code);
        const size = 2 * 1024 * 1024;
        blocked.write(Buffer.alloc(size), canceled);
        blocked.write("never", canceled);
        blocked.end(canceled);
        blocked.once("ready", () => setTimeout(() => {
          blocked.destroy();
          const buf = Buffer.alloc(65536);
          let count = 0;
          while (count < size) count += fs.readSync(peer, buf, 0, buf.length, null);
        }, 10));
        await new Promise(resolve => blocked.once("close", resolve));
        if (events.length !== 3 || events.some(e => e !== "ERR_STREAM_DESTROYED") ||
            blocked.bytesWritten !== size) throw Error("cancel order " + events);
        fs.closeSync(peer);
        console.log("ok");
    "#,
        true,
    );
}

#[test]
fn streams_obey_backpressure_and_cancel_pending_opens() {
    run_fixture(
        "fs-stream-order",
        r#"
        import fs from "node:fs";
        const closed = stream => new Promise(resolve => stream.once("close", resolve));
        const events = [];
        const output = fs.createWriteStream("file", { highWaterMark: 2 });
        const done = closed(output);
        for (const name of ["open", "ready", "drain", "finish"])
          output.on(name, () => events.push(name));
        if (output.write("ab", () => events.push("write"))) throw Error("no backpressure");
        output.end("cd", () => events.push("end"));
        await done;
        if (events.join() !== "open,ready,write,drain,end,finish" || output.bytesWritten !== 4)
          throw Error("write order " + events);

        const input = fs.createReadStream("file", { highWaterMark: 1 });
        let text = "";
        input.on("data", chunk => {
          text += chunk.toString();
          if (text === "a") {
            input.pause();
            setTimeout(() => {
              if (input.bytesRead !== 1) throw Error("read while paused");
              input.resume();
            }, 10);
          }
        });
        await closed(input);
        if (text !== "abcd") throw Error("read order " + text);

        for (const stream of [fs.createReadStream("file"), fs.createWriteStream("empty")]) {
          const close = closed(stream);
          stream.on("open", () => { throw Error("late open"); });
          stream.on("data", () => { throw Error("late data"); });
          stream.destroy();
          await close;
          if (stream.fd !== null) throw Error("leaked descriptor");
        }
        console.log("ok");
    "#,
        false,
    );
}

#[test]
fn watch_file_polls_once_per_change_and_removes_listeners() {
    run_fixture(
        "fs-watch-worker",
        r#"
        import fs from "node:fs";
        const path = "watched";
        const stale = () => { throw Error("removed listener"); };
        fs.watchFile(path, { interval: 5 }, stale);
        fs.unwatchFile(path);
        const watcher = fs.watchFile(path, { interval: 5 }, stale);
        let calls = 0;
        const changed = (cur, prev) => {
          if (prev.size !== calls || cur.size !== calls + 1) throw Error("wrong snapshot");
          if (++calls === 1) fs.writeFileSync(path, "ab");
          else fs.unwatchFile(path);
        };
        fs.watchFile(path, changed);
        fs.unwatchFile(path, stale);
        setTimeout(() => fs.writeFileSync(path, "a"), 50);
        setTimeout(() => {
          if (calls !== 2 || watcher.listenerCount("change")) throw Error("calls " + calls);
          console.log("ok");
        }, 250);
    "#,
        false,
    );
}
