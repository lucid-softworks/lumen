fn run(dir: &std::path::Path, script: &str) -> String {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(dir)
        .args(["-e", script])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn tree(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("lumen-{name}-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("root/a/b/c")).unwrap();
    std::fs::create_dir_all(dir.join("root/empty")).unwrap();
    for file in ["0", "a/1", "a/b/2", "a/b/c/3", "z"] {
        std::fs::write(dir.join("root").join(file), []).unwrap();
    }
    dir
}

#[test]
fn recursive_listings_hold_every_level() {
    let dir = tree("readdir-recursive");
    let output = run(
        &dir,
        r#"
        const fs = require("node:fs"), { sep } = require("node:path");
        const expected = "0,a,empty,z,a/1,a/b,a/b/2,a/b/c,a/b/c/3";
        const names = (list) => list.join().replaceAll(sep, "/");
        const joined = (list) => names(list.map((e) => e.parentPath + sep + e.name));
        const full = expected.split(",").map((name) => "root/" + name).join();
        const types = { recursive: true, withFileTypes: true };
        const check = (ok) => console.log(ok);

        check(names(fs.readdirSync("root", { recursive: true })) === expected);
        check(joined(fs.readdirSync("root", types)) === full);
        const nested = fs.readdirSync("./root/", types);
        check(nested[0].parentPath === "./root/" && nested[4].parentPath === "root" + sep + "a");
        check(nested.filter((e) => e.isDirectory()).map((e) => e.name).join() === "a,empty,b,c");
        const buffers = fs.readdirSync("root", { recursive: true, encoding: "buffer" });
        check(buffers.every(Buffer.isBuffer) && names(buffers) === expected);
        check(fs.readdirSync("root", { recursive: false }).join() === "0,a,empty,z");
        try { fs.readdirSync("root", { recursive: 1 }); } catch (e) { check(e.code === "ERR_INVALID_ARG_TYPE"); }

        const sorted = (list) => joined(list).split(",").sort().join();
        const dir = fs.opendirSync("root", { recursive: true }), found = [];
        for (let entry; (entry = dir.readSync()); ) found.push(entry);
        dir.closeSync();
        check(sorted(found) === full.split(",").sort().join());

        (async () => {
            check(names(await fs.promises.readdir("root", { recursive: true })) === expected);
            check(joined(await fs.promises.readdir("root", types)) === full);
            const list = [];
            for await (const entry of await fs.promises.opendir("root", { recursive: true })) list.push(entry);
            check(sorted(list) === full.split(",").sort().join());
            await fs.promises.readdir("missing", { recursive: true }).catch((e) => check(e.code === "ENOENT"));
            check((await fs.promises.readdir("root", { recursive: 1 })).length === 9);
            for (const recursive of [1, 0]) {
                try { fs.readdir("root", { recursive }, () => check(false)); check(false); }
                catch (e) { check(e.code === "ERR_INVALID_ARG_TYPE"); }
            }
            fs.readdir("root", { recursive: true }, (err, list) => check(!err && names(list) === expected));
        })();
        "#,
    );
    std::fs::remove_dir_all(dir).unwrap();
    assert_eq!(output, "true\n".repeat(16));
}

#[cfg(unix)]
#[test]
fn readdir_enters_linked_directories_and_opendir_does_not() {
    let dir = tree("readdir-links");
    std::os::unix::fs::symlink("a/b", dir.join("root/link")).unwrap();
    std::os::unix::fs::symlink("gone", dir.join("root/broken")).unwrap();
    let output = run(
        &dir,
        r#"
        const fs = require("node:fs"), options = { recursive: true };
        const linked = (list) => list.filter((name) => /link|broken/.test(name)).join();
        const entries = (list) => linked(list.map((e) => e.parentPath + "/" + e.name));
        console.log(linked(fs.readdirSync("root", options)));
        console.log(entries(fs.readdirSync("root", { ...options, withFileTypes: true })));
        const dir = fs.opendirSync("root", options), found = [];
        for (let entry; (entry = dir.readSync()); ) found.push(entry);
        console.log(entries(found.sort((a, b) => a.name < b.name ? -1 : 1)));
        fs.promises.readdir("root", options).then((list) => console.log(linked(list)));
        "#,
    );
    std::fs::remove_dir_all(dir).unwrap();
    let names = "broken,link,link/2,link/c,link/c/3";
    let full = "root/broken,root/link,root/link/2,root/link/c,root/link/c/3";
    assert_eq!(
        output,
        format!("{names}\n{full}\nroot/broken,root/link\n{names}\n")
    );
}

#[test]
fn directory_entries_use_the_requested_encoding() {
    let dir = tree("readdir-encoding");
    let output = run(
        &dir,
        r#"
        const fs = require("node:fs"), { join, sep } = require("node:path");
        const list = (root, options) => fs.readdirSync(root, { withFileTypes: true, ...options });
        const text = (value) => Buffer.isBuffer(value) ? `<${value}>` : value;
        const show = (entries) => console.log(
            entries.map((e) => `${text(e.parentPath)}:${text(e.name)}`).join().replaceAll(sep, "/"));
        show(list("root", { encoding: "buffer" }));
        show(list("root", { encoding: "buffer", recursive: true }));
        show(list(join("root", "a"), { encoding: "hex", recursive: true }));
        fs.promises.readdir("root", { encoding: "buffer", withFileTypes: true }).then(show);
        "#,
    );
    std::fs::remove_dir_all(dir).unwrap();
    let top = "root:<0>,root:<a>,root:<empty>,root:<z>";
    let nested = "<root/a>:<1>,<root/a>:<b>,<root/a/b>:<2>,<root/a/b>:<c>,<root/a/b/c>:<3>";
    let hex = "root/a:31,root/a:62,root/a/62:32,root/a/62:63,root/a/622f63:33";
    // The separator is a part of the encoded path.
    let hex = if cfg!(windows) {
        hex.replace("622f63", "625c63")
    } else {
        hex.into()
    };
    assert_eq!(output, format!("{top}\n{top},{nested}\n{hex}\n{top}\n"));
}

#[test]
fn a_buffer_path_stays_a_buffer_in_every_encoding() {
    let dir = tree("readdir-buffer-root");
    let output = run(
        &dir,
        r#"
        const fs = require("node:fs"), { sep } = require("node:path");
        const root = Buffer.from("root"), text = (v) => Buffer.isBuffer(v) ? `<${v}>` : v;
        const show = (list) => console.log(list.slice(0, 5).map((e) =>
            e.name ? `${text(e.parentPath)}:${text(e.name)}` : text(e)).join().replaceAll(sep, "/"));
        const types = { recursive: true, withFileTypes: true };
        show(fs.readdirSync(root));
        show(fs.readdirSync(root, types));
        show(fs.readdirSync(root, { ...types, encoding: "hex" }));
        fs.promises.readdir(root, { ...types, encoding: "hex" }).then(show);
        "#,
    );
    std::fs::remove_dir_all(dir).unwrap();
    let text = "<root>:0,<root>:a,<root>:empty,<root>:z,<root/a>:1";
    let hex = "<root>:30,<root>:61,<root>:656d707479,<root>:7a,<root/61>:31";
    assert_eq!(output, format!("0,a,empty,z\n{text}\n{hex}\n{hex}\n"));
}

#[test]
fn options_are_read_as_often_as_in_node() {
    let dir = tree("readdir-getters");
    let output = run(
        &dir,
        r#"
        const fs = require("node:fs");
        let reads;
        // True on odd reads only.
        const options = () => (reads = 0, { get recursive() { return ++reads % 2 === 1; } });
        const show = (list) => console.log(reads, list.length);
        (async () => {
            show(fs.readdirSync("root", options()));
            show(await new Promise((done) => fs.readdir("root", options(), (_, list) => done(list))));
            show(await fs.promises.readdir("root", options()));
            // A change after the call has no effect.
            for (const call of [
                (o) => new Promise((done) => fs.readdir("root", o, (_, list) => done(list))),
                (o) => fs.promises.readdir("root", o),
            ]) {
                const changed = { recursive: true }, list = call(changed);
                Object.assign(changed, { recursive: false, withFileTypes: true, encoding: "hex" });
                console.log((await list).slice(0, 2).join());
            }
        })();
        "#,
    );
    std::fs::remove_dir_all(dir).unwrap();
    assert_eq!(output, "3 9\n3 9\n1 9\n0,a\n0,a\n");
}

#[test]
fn option_getters_are_read_in_the_order_of_node() {
    let dir = tree("readdir-getter-order");
    let output = run(
        &dir,
        r#"
        const fs = require("node:fs");
        const forms = [
            async (options) => fs.readdirSync("root", options),
            (options) => new Promise((done, fail) =>
                fs.readdir("root", options, (err, list) => err ? fail(err) : done(list))),
            (options) => fs.promises.readdir("root", options),
        ];
        // `encodings` are the values of the first, second and third read.
        async function check(recursive, encodings) {
            for (const call of forms) {
                let order = "", reads = 0, result;
                const options = {
                    get recursive() { order += "r"; return recursive; },
                    get withFileTypes() { order += "t"; return false; },
                    get encoding() {
                        order += "e";
                        const value = encodings[reads++];
                        if (value === "throw") throw Error("read " + reads);
                        return value;
                    },
                };
                try { result = (await call(options)).slice(0, 2).join(); }
                catch (err) { result = err.code ?? err.message; }
                console.log(order, result);
            }
        }
        (async () => {
            await check(true, ["utf8", "hex", "hex"]);
            await check(false, ["utf8", "hex", "hex"]);
            await check(true, ["utf8", "utf8", "throw"]);
            await check(true, ["buffer", "hex"]);
            await check(true, ["utf8", "buffer"]);
            await check(true, ["utf8", "utf8", "unknown"]);
        })();
        "#,
    );
    std::fs::remove_dir_all(dir).unwrap();
    // The output of Node v26.15.1, for the sync, callback and promise forms in turn.
    let expected = [
        ["eerrrte 30,61", "eerrrte 30,61", "eerte 30,61"],
        ["eerrrett 30,61", "eerrrtet 30,61", "eerte 30,61"],
        ["eerrrte read 3", "eerrrte read 3", "eerte read 3"],
        ["errrte 30,61", "errrte 30,61", "erte 30,61"],
        ["ee ERR_INVALID_ARG_VALUE"; 3],
        ["eerrrte 0,a", "eerrrte 0,a", "eerte 0,a"],
    ];
    assert_eq!(output, expected.concat().join("\n") + "\n");
}

#[test]
fn an_unknown_encoding_is_rejected_before_reading() {
    let dir = tree("readdir-bad-encoding");
    let output = run(
        &dir,
        r#"
        const fs = require("node:fs"), invalid = (e) => console.log(e.code === "ERR_INVALID_ARG_VALUE");
        const unexpected = () => console.log("accepted");
        (async () => {
            const bad = "not-a-real-encoding";
            // The directory does not exist, and `recursive` is also wrong in the last one.
            for (const options of [bad, { encoding: bad }, { encoding: "BUFFER" }, { encoding: bad, recursive: 1 }]) {
                try { fs.readdirSync("missing", options); unexpected(); } catch (e) { invalid(e); }
                try { fs.readdir("missing", options, unexpected); unexpected(); } catch (e) { invalid(e); }
                await fs.promises.readdir("missing", options).then(unexpected, invalid);
            }
            console.log(fs.readdirSync("root", { encoding: "HEX" }).join());
            console.log(fs.readdirSync("root", { encoding: null }).join());
        })();
        "#,
    );
    std::fs::remove_dir_all(dir).unwrap();
    assert_eq!(
        output,
        format!("{}30,61,656d707479,7a\n0,a,empty,z\n", "true\n".repeat(12))
    );
}

#[cfg(unix)]
#[test]
fn listings_keep_names_that_are_not_utf8() {
    use std::os::unix::ffi::OsStrExt;
    let name = |bytes| std::ffi::OsStr::from_bytes(bytes);
    let dir = tree("readdir-bytes");
    let inner = dir.join("root/empty").join(name(b"d\xfd"));
    if let Err(err) = std::fs::create_dir(&inner) {
        // Some macOS volumes reject these names with EINVAL or EILSEQ.
        let rejected = cfg!(target_os = "macos") && matches!(err.raw_os_error(), Some(22 | 92));
        assert!(rejected, "{err}");
        eprintln!("Skipping byte names: {err}");
        std::fs::remove_dir_all(dir).unwrap();
        return;
    }
    std::fs::write(inner.join(name(b"\xfe")), []).unwrap();
    let output = run(
        &dir,
        r#"
        const fs = require("node:fs"), root = "root/empty";
        const hex = (value) => Buffer.isBuffer(value) ? value.toString("hex") : value;
        const show = (list) => console.log(list.map(hex).join());
        const showTypes = (list) => show(list.flatMap((e) => [e.parentPath, e.name]));
        const options = { recursive: true, encoding: "buffer" };
        show(fs.readdirSync(root, { encoding: "buffer" }));
        show(fs.readdirSync(root, options));
        showTypes(fs.readdirSync(root, { ...options, withFileTypes: true }));
        const inner = Buffer.from("726f6f742f656d7074792f64fd", "hex");
        show(fs.readdirSync(inner, options));
        show(fs.readdirSync(inner, { recursive: true, encoding: "hex" }));
        show(fs.readdirSync(inner));
        showTypes(fs.readdirSync(inner, { encoding: "latin1", withFileTypes: true }));
        show(fs.readdirSync(root, { recursive: true }));
        fs.promises.readdir(root, options).then(show);
        "#,
    );
    std::fs::remove_dir_all(dir).unwrap();
    assert_eq!(
        output,
        "64fd\n64fd,64fd2ffe\nroot/empty,64fd,726f6f742f656d7074792f64fd,fe\nfe\n\
         fe\n\u{fffd}\n726f6f742f656d7074792f64fd,\u{fe}\n\
         d\u{fffd},d\u{fffd}/\u{fffd}\n64fd,64fd2ffe\n"
    );
}
