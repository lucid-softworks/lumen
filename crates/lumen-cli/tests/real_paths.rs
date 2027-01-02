//! Real paths, and the module paths that come from them, look like the paths scripts build.

use std::path::{Path, PathBuf};
use std::process::Command;

struct Project(PathBuf);

impl Project {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("lumen-real-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, name: &str, text: &str) {
        let file = name
            .split('/')
            .fold(self.0.clone(), |dir, part| dir.join(part));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn run(&self, entry: &str) {
        let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
            .arg(entry)
            .current_dir(&self.0)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{entry}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        // Remove the link first, so nothing is deleted through it.
        let link = self.0.join("link");
        let _ = std::fs::remove_file(&link).or_else(|_| std::fs::remove_dir(&link));
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Links `link` to the directory `target`. A junction needs no privilege on Windows.
fn link_directory(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    assert!(Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([link, target])
        .output()
        .unwrap()
        .status
        .success());
}

const CHECK: &str = r#"
    const check = (label, found, expected) => {
        if (found !== expected) throw Error(`${label}: expected ${expected}, got ${found}`);
    };
"#;

#[test]
fn modules_have_ordinary_paths() {
    let project = Project::new("modules");
    project.write("lib/dep.cjs", "module.exports = [__filename, __dirname];");
    project.write(
        "lib/dep.mjs",
        "export const { filename, dirname, url } = import.meta;",
    );
    project.write("node_modules/pkg/index.js", "module.exports = __filename;");
    let body = r#"
        // The directory can itself be behind a link, which the current directory does not show.
        const root = fs.realpathSync(process.cwd());
        if (root.startsWith("\\\\?\\")) throw Error(root);
        const at = (...names) => path.join(root, ...names);
        const [file, dir] = require("./lib/dep.cjs");
        check("dependency", file, at("lib", "dep.cjs"));
        check("its directory", dir, at("lib"));
        check("package", require("pkg"), at("node_modules", "pkg", "index.js"));
        check("resolve", require.resolve("./lib/dep.cjs"), at("lib", "dep.cjs"));
        check("resolve a full path", require.resolve(at("lib", "dep.cjs")), at("lib", "dep.cjs"));
        check("cache", at("lib", "dep.cjs") in require.cache, true);
        check("relative", path.relative(root, file), path.join("lib", "dep.cjs"));
        const esm = (esm) => {
            check("module", esm.filename, at("lib", "dep.mjs"));
            check("module directory", esm.dirname, at("lib"));
            check("module URL", esm.url, pathToFileURL(at("lib", "dep.mjs")).href);
        };
    "#;
    project.write(
        "main.cjs",
        &format!(
            r#"const fs = require("fs"), path = require("path"), {{ pathToFileURL }} = require("url");
            {CHECK}{body}
            check("entry", __filename, at("main.cjs"));
            check("main", require.main.filename, at("main.cjs"));
            import("./lib/dep.mjs").then(esm);"#
        ),
    );
    project.write(
        "main.mjs",
        &format!(
            r#"import fs from "node:fs";
            import path from "node:path";
            import {{ createRequire }} from "node:module";
            import {{ fileURLToPath, pathToFileURL }} from "node:url";
            const require = createRequire(import.meta.url);
            {CHECK}{body}
            check("entry", import.meta.filename, at("main.mjs"));
            check("entry URL", fileURLToPath(import.meta.url), at("main.mjs"));
            esm(await import("./lib/dep.mjs"));"#
        ),
    );
    project.run("main.cjs");
    project.run("main.mjs");
}

#[test]
fn realpath_follows_links_and_reports_missing_files() {
    let project = Project::new("path");
    project.write("dir/file", "text");
    link_directory(&project.0.join("dir"), &project.0.join("link"));
    project.write(
        "main.mjs",
        &format!(
            r#"import fs from "node:fs";
            import path from "node:path";
            {CHECK}
            const root = fs.realpathSync(".");
            const at = (...names) => path.join(root, ...names);
            const callback = (method) => (file) => new Promise((resolve, reject) => {{
                method(file, (error, found) => (error ? reject(error) : resolve(found)));
            }});
            // Only these two check one component after the other.
            const steps = [async (file) => fs.realpathSync(file), callback(fs.realpath)];
            const native = [
                async (file) => fs.realpathSync.native(file),
                callback(fs.realpath.native),
                fs.promises.realpath,
            ];
            const error = (e) => `${{e.code}} ${{e.syscall}} ${{e.path}}`;
            for (const realpath of [...steps, ...native]) {{
                check("file", await realpath(at("dir", "file")), at("dir", "file"));
                check("relative", await realpath("dir/../dir/file"), at("dir", "file"));
                check("link", await realpath(at("link", "file")), at("dir", "file"));
                check("directory", await realpath(at("link")), at("dir"));
            }}
            // Only the steps drop a missing component in front of `..` from the text. Windows does
            // that for every path.
            const windows = process.platform === "win32";
            for (const given of ["missing/../dir/file", `${{root}}/dir/missing/x/../../file`]) {{
                for (const realpath of steps) {{
                    check(given, await realpath(given).catch(error), at("dir", "file"));
                }}
                for (const realpath of native) {{
                    const expected = windows ? at("dir", "file") : `ENOENT realpath ${{given}}`;
                    check(`native ${{given}}`, await realpath(given).catch(error), expected);
                }}
            }}
            for (const realpath of steps) {{
                check("empty", await realpath(""), root);
                check("behind a file", await realpath("dir/file/..").catch(error), at("dir"));
                const lost = await realpath(`${{root}}/missing/../dir/lost/x`).catch(error);
                check("missing after ..", lost, `ENOENT lstat ${{at("dir", "lost")}}`);
            }}
            const missing = at("dir", "missing"), deep = path.join(missing, "deep");
            for (const realpath of steps) {{
                check("missing", await realpath(missing).catch(error), `ENOENT lstat ${{missing}}`);
                check("deep", await realpath(deep).catch(error), `ENOENT lstat ${{missing}}`);
            }}
            for (const realpath of native) {{
                check("missing", await realpath(missing).catch(error), `ENOENT realpath ${{missing}}`);
                check("deep", await realpath(deep).catch(error), `ENOENT realpath ${{deep}}`);
            }}
            fs.renameSync(at("dir"), at("moved"));
            for (const realpath of steps) {{
                check("broken", await realpath(at("link")).catch(error), `ENOENT stat ${{at("link")}}`);
            }}
            for (const realpath of native) {{
                check("broken", await realpath(at("link")).catch(error), `ENOENT realpath ${{at("link")}}`);
            }}"#
        ),
    );
    project.run("main.mjs");
}
