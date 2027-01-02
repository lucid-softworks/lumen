//! Links to directories are directories on Windows, and need their own calls.
#![cfg(windows)]

use std::os::windows::fs::{symlink_dir, symlink_file};
use std::path::PathBuf;
use std::process::Command;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("lumen-links-{name}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("dir")).unwrap();
        std::fs::write(dir.join("dir").join("file"), "text").unwrap();
        Self(dir)
    }

    fn run(&self, source: &str) {
        let source = format!(
            r#"const fs = require("fs"), path = require("path");
            const root = process.cwd(), at = (...names) => path.join(root, ...names);
            const check = (label, found, expected) => {{
                if (found !== expected) throw Error(`${{label}}: expected ${{expected}}, got ${{found}}`);
            }};
            const exists = (name) => fs.readdirSync(root).includes(name);
            (async () => {{ {source} }})();"#
        );
        std::fs::write(self.0.join("main.cjs"), source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
            .arg("main.cjs")
            .current_dir(&self.0)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        // No call follows a link to delete what is behind it.
        let text = std::fs::read_to_string(self.0.join("dir").join("file"));
        assert_eq!(text.unwrap(), "text");
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        // This deletes links, and not their targets.
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn junctions_hold_the_full_target() {
    let dir = Dir::new("create");
    dir.run(
        r#"
        fs.mkdirSync("deep");
        const same = (link) => check(link, fs.readlinkSync(link), at("dir"));
        fs.symlinkSync(at("dir"), "full", "junction");
        same("full");
        // A relative target starts at the directory of the link.
        fs.symlinkSync("../dir", "deep/link", "junction");
        same("deep/link");
        fs.symlinkSync(root.replaceAll("\\", "/") + "/dir/", "slashes", "junction");
        same("slashes");
        fs.symlinkSync("\\\\?\\" + at("dir"), "verbatim", "junction");
        check("verbatim", fs.readFileSync(path.join("verbatim", "file"), "utf8"), "text");
        fs.mkdirSync("ünï 目");
        fs.symlinkSync("ünï 目", "unicode", "junction");
        check("unicode", fs.readlinkSync("unicode"), at("ünï 目"));
        for (const link of ["full", "deep/link", "slashes"]) {
            check("read", fs.readFileSync(path.join(link, "file"), "utf8"), "text");
            check("link", fs.lstatSync(link).isSymbolicLink(), true);
            check("target", fs.statSync(link).isDirectory(), true);
        }

        // The target can appear later.
        fs.symlinkSync("later", "early", "junction");
        check("no target", fs.existsSync("early"), false);
        fs.mkdirSync("later");
        check("target", fs.existsSync("early"), true);

        const code = (target, link) => {
            try { fs.symlinkSync(target, link, "junction"); } catch (error) { return error.code; }
        };
        check("existing link", code("dir", "full"), "EEXIST");
        check("no parent", code("dir", "missing/link"), "ENOENT");
        // A failure leaves nothing behind.
        if (code("x".repeat(9000), "long") === undefined) throw Error("long target");
        check("long target", exists("long"), false);
    "#,
    );
}

#[test]
fn unlink_and_rm_delete_junctions() {
    let dir = Dir::new("delete");
    dir.run(
        r#"
        const callback = (name) => (...args) => new Promise((resolve, reject) => {
            fs[name](...args, (error) => (error ? reject(error) : resolve()));
        });
        const calls = {
            unlinkSync: fs.unlinkSync, rmSync: fs.rmSync, rmdirSync: fs.rmdirSync,
            unlink: callback("unlink"), rm: callback("rm"),
            "promises.unlink": fs.promises.unlink, "promises.rm": fs.promises.rm,
            "rmSync recursive": (link) => fs.rmSync(link, { recursive: true }),
            "rm recursive": (link) => fs.promises.rm(link, { recursive: true, force: true }),
        };
        for (const [name, call] of Object.entries(calls)) {
            for (const target of ["dir", "missing"]) {
                fs.symlinkSync(target, "link", "junction");
                await call("link");
                check(`${name} of a link to ${target}`, exists("link"), false);
            }
        }
        fs.mkdirSync("tree");
        fs.symlinkSync("dir", "tree/link", "junction");
        fs.rmSync("tree", { recursive: true });
        check("tree", exists("tree"), false);

        // Only a link is deleted like this, and not a directory.
        fs.mkdirSync("empty");
        for (const call of [fs.unlinkSync, fs.promises.unlink]) {
            let failed = false;
            try { await call("empty"); } catch { failed = true; }
            check("unlink of a directory", failed && exists("empty"), true);
        }
    "#,
    );
}

/// Symbolic links need a privilege or the developer mode, which CI has.
#[test]
fn symbolic_links_follow_their_target() {
    let dir = Dir::new("symbolic");
    let probe = dir.0.join("probe");
    if symlink_file("dir", &probe).is_err() {
        eprintln!("skipped: no privilege for symbolic links");
        return;
    }
    std::fs::remove_file(probe).unwrap();
    symlink_dir("dir", dir.0.join("link")).unwrap();
    dir.run(
        r#"
        fs.unlinkSync("link");
        check("unlink", exists("link"), false);
        // Without a type, the target decides. It starts at the directory of the link.
        fs.mkdirSync("deep");
        fs.symlinkSync("../dir", "deep/found");
        fs.symlinkSync("../dir", "deep/given", "dir");
        for (const link of ["deep/found", "deep/given"]) {
            check(link, fs.readFileSync(`${link}/file`, "utf8"), "text");
            check(link, fs.readlinkSync(link), "..\\dir");
        }
        fs.symlinkSync("dir/file", "file");
        check("file", fs.readFileSync("file", "utf8"), "text");
    "#,
    );
}
