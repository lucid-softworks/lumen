use lumen_runtime::Runtime;

#[test]
fn recursive_mkdir_reports_what_it_created() {
    let dir = std::env::temp_dir().join(format!("lumen-mkdir-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("file"), "text").unwrap();
    let source = r#"
        import fs from "node:fs";
        import path from "node:path";
        const root = ROOT;
        const at = (...names) => path.join(root, ...names);
        const recursive = { recursive: true };
        const check = (label, found, expected) => {
            if (found !== expected) throw Error(`${label}: expected ${expected}, got ${found}`);
        };
        const code = (run) => { try { run(); return "no error"; } catch (e) { return `${e.code} ${e.syscall} ${e.path}`; } };

        check("plain", fs.mkdirSync(at("plain")), undefined);
        check("all new", fs.mkdirSync(at("a", "b", "c"), recursive), at("a"));
        check("nothing new", fs.mkdirSync(at("a", "b", "c"), recursive), undefined);
        check("partly new", fs.mkdirSync(at("a", "b", "d", "e"), recursive), at("a", "b", "d"));
        check("only the last", fs.mkdirSync(at("a", "f"), recursive), at("a", "f"));
        check("trailing slash", fs.mkdirSync(`${root}/g/h/`, recursive), at("g"));
        check("trailing slash of the first", fs.mkdirSync(`${root}/q/`, recursive), at("q"));
        check("trailing dot", fs.mkdirSync(`${root}/i/.`, recursive), at("i"));
        fs.mkdirSync(`${root}/j/../k/l`, recursive);
        for (const made of ["a/b/c", "a/b/d/e", "a/f", "g/h", "i", "k/l"]) {
            check(made, fs.statSync(at(made)).isDirectory(), true);
        }

        // A file in the way is an error, and it stays.
        check("file", code(() => fs.mkdirSync(at("file"), recursive)), `EEXIST mkdir ${at("file")}`);
        // A suffix asks for a directory. Windows drops it before it looks at the disk.
        for (const suffix of ["/", "/.", "//", "/./"]) {
            const found = code(() => fs.mkdirSync(at("file") + suffix, recursive)).split(" ")[0];
            check(`file${suffix}`, found, process.platform === "win32" ? "EEXIST" : "ENOTDIR");
            check(`directory${suffix}`, fs.mkdirSync(at("plain") + suffix, recursive), undefined);
        }
        for (const below of [at("file", "x"), at("file", "x", "y")]) {
            check("below a file", code(() => fs.mkdirSync(below, recursive)), `ENOTDIR mkdir ${below}`);
        }
        fs.symlinkSync(at("nowhere"), at("dangling"), "junction");
        for (const path of [at("dangling"), at("dangling", "x")]) {
            check("link to nothing", code(() => fs.mkdirSync(path, recursive)), `ENOENT mkdir ${path}`);
        }
        check("empty", code(() => fs.mkdirSync("", recursive)), "ENOENT mkdir ");
        check("content", fs.readFileSync(at("file"), "utf8"), "text");

        check("promise", await fs.promises.mkdir(at("m", "n"), recursive), at("m"));
        check("promise again", await fs.promises.mkdir(at("m", "n"), recursive), undefined);
        check("rejection", await fs.promises.mkdir(at("file"), recursive).catch((e) => e.code), "EEXIST");
        const first = await new Promise((resolve, reject) => {
            fs.mkdir(at("o", "p"), recursive, (error, made) => (error ? reject(error) : resolve(made)));
        });
        check("callback", first, at("o"));

        // Calls that race for the same parents all succeed, and one of them made the first.
        const made = await Promise.all(Array.from({ length: 20 }, (_, i) =>
            fs.promises.mkdir(at("race", "deep", "er", String(i)), recursive)));
        check("race", fs.readdirSync(at("race", "deep", "er")).length, 20);
        check("race winner", made.filter((name) => name === at("race")).length, 1);
    "#
    .replace("ROOT", &format!("{:?}", dir.to_string_lossy()));
    let mut runtime = Runtime::new();
    let result = runtime.eval_module(&source, "mkdir_recursive.mjs");
    std::fs::remove_dir_all(&dir).unwrap();
    result.unwrap();
}
