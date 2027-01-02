use lumen_runtime::Runtime;

/// Every system checks the type of a link, and only Windows uses it.
#[test]
fn symlink_checks_the_type_of_the_link() {
    let dir = std::env::temp_dir().join(format!("lumen-symlink-types-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("dir")).unwrap();
    std::fs::write(dir.join("dir").join("file"), "text").unwrap();
    let source = r#"
        import fs from "node:fs";
        import path from "node:path";
        const root = ROOT;
        const at = (...names) => path.join(root, ...names);
        const check = (label, found, expected) => {
            if (found !== expected) throw Error(`${label}: expected ${expected}, got ${found}`);
        };
        const callback = (...args) => new Promise((resolve, reject) => {
            fs.symlink(...args, (error) => (error ? reject(error) : resolve()));
        });
        for (const type of ["junk", "", 1, {}]) {
            const code = (error) => error.code;
            let sync, called;
            try { fs.symlinkSync("dir", at("bad"), type); } catch (error) { sync = error.code; }
            try { fs.symlink("dir", at("bad"), type, () => {}); } catch (error) { called = error.code; }
            check("sync", sync, "ERR_INVALID_ARG_VALUE");
            check("callback", called, "ERR_INVALID_ARG_VALUE");
            check("promise", await fs.promises.symlink("dir", at("bad"), type).catch(code), "ERR_INVALID_ARG_VALUE");
        }
        check("no link", fs.readdirSync(root).join(), "dir");

        // A junction needs no privilege on Windows. Other systems create an ordinary link.
        const links = [
            async (...args) => fs.symlinkSync(...args),
            callback,
            fs.promises.symlink,
        ];
        const types = process.platform === "win32" ? ["junction"] : ["junction", "dir", "file", null, undefined];
        for (const symlink of links) {
            for (const type of types) {
                await symlink("dir", at("link"), type);
                check("is a link", fs.lstatSync(at("link")).isSymbolicLink(), true);
                check("follows", fs.readFileSync(at("link", "file"), "utf8"), "text");
                fs.unlinkSync(at("link"));
                check("link is deleted", fs.readdirSync(root).join(), "dir");
                check("target stays", fs.readFileSync(at("dir", "file"), "utf8"), "text");
            }
        }
        if (process.platform !== "win32") {
            await callback("dir", at("link"));
            check("without a type", fs.readlinkSync(at("link")), "dir");
            fs.unlinkSync(at("link"));
        }
    "#
    .replace("ROOT", &format!("{:?}", dir.to_string_lossy()));
    let mut runtime = Runtime::new();
    let result = runtime.eval_module(&source, "symlink_types.mjs");
    std::fs::remove_dir_all(&dir).unwrap();
    result.unwrap();
}
