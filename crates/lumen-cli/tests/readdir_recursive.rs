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
            fs.readdir("root", { recursive: true }, (err, list) => check(!err && names(list) === expected));
        })();
        "#,
    );
    std::fs::remove_dir_all(dir).unwrap();
    assert_eq!(output, "true\n".repeat(13));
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
