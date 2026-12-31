use lumen_runtime::Runtime;

#[test]
fn two_path_fs_errors_name_the_destination() {
    let dir = std::env::temp_dir().join(format!("lumen-fs-error-dest-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let base = dir.display().to_string().replace('\\', "/");
    let source = format!(
        r#"
            import fs from "node:fs";
            const from = "{base}/missing", to = "{base}/no-directory/target";
            const check = (error, syscall) => {{
                if (error?.code !== "ENOENT" || error.syscall !== syscall) throw Error(`${{syscall}}: ${{error}}`);
                if (error.path !== from || error.dest !== to) throw Error(`${{syscall}}: ${{error.path}}, ${{error.dest}}`);
                if (!error.message.endsWith(`${{syscall}} '${{from}}' -> '${{to}}'`)) throw Error(error.message);
            }};
            for (const method of ["copyFile", "rename", "link", "symlink"]) {{
                const syscall = method.toLowerCase();
                check(await fs.promises[method](from, to).catch((e) => e), syscall);
                let error;
                try {{ fs[`${{method}}Sync`](from, to); }} catch (e) {{ error = e; }}
                check(error, syscall);
            }}

            // Operations on one path have no destination.
            const error = await fs.promises.readFile(from).catch((e) => e);
            if ("dest" in error) throw Error("readFile has a dest");
            "#
    );
    let mut runtime = Runtime::new();
    let result = runtime.eval_module(&source, "fs_error_dest.mjs");
    let _ = std::fs::remove_dir_all(&dir);
    result.unwrap();
}
