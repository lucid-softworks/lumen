use std::{fs, process::Command};

#[cfg(windows)]
#[test]
fn worker_accepts_windows_relative_paths_but_rejects_bare_names() {
    let root = std::env::temp_dir().join(format!("lumen-worker-path-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("child.cjs"), "console.log('loaded')").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .args([
            "-e",
            r#"
            const { Worker } = require("node:worker_threads");
            try {
                new Worker("child.cjs");
                throw new Error("accepted a bare filename");
            } catch (error) {
                if (!(error instanceof TypeError)) throw error;
            }
            new Worker(".\\child.cjs");
        "#,
        ])
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "loaded");
}

#[test]
fn worker_loads_a_hundred_commonjs_modules() {
    let root = std::env::temp_dir().join(format!("lumen-worker-chain-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    for i in 0..99 {
        fs::write(
            root.join(format!("{i}.cjs")),
            format!("require('./{}.cjs')", i + 1),
        )
        .unwrap();
    }
    fs::write(root.join("99.cjs"), "module.exports=1").unwrap();
    fs::write(
        root.join("main.cjs"),
        r#"
const {Worker} = require("node:worker_threads");
new Worker(process.cwd()+"/0.cjs").on("exit", n => console.log("exit", n));
"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.cjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), "exit 0");
}

#[test]
fn web_worker_preloads_runtime_plugins_before_entry() {
    let root = std::env::temp_dir().join(format!("lumen-worker-plugin-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("common.js"), "module.exports = 'original'").unwrap();
    fs::write(
        root.join("worker.js"),
        "postMessage(require('./common.js'))",
    )
    .unwrap();
    fs::write(
        root.join("plugin.cjs"),
        r#"
        Bun.plugin({ name: "worker-loader", setup(builder) {
            builder.onLoad({ filter: /common\.js$/ }, () => ({
                contents: 'module.exports = "transformed"', loader: "js"
            }));
        }});
        "#,
    )
    .unwrap();
    fs::write(
        root.join("main.cjs"),
        r#"
        require("./plugin.cjs");
        console.log("main", require("./common.js"));
        const worker = new Worker("./worker.js", { preload: "./plugin.cjs" });
        worker.onmessage = e => { console.log("worker", e.data); process.exit(0); };
        worker.onerror = e => { console.error(e.message); process.exit(1); };
        "#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.cjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "main transformed\nworker transformed\n"
    );
}
