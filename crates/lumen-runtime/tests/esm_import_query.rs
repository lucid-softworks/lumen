use std::fs;

use lumen_runtime::{Runtime, Value};

#[test]
fn dynamic_import_preserves_query_in_module_identity() {
    let dir = std::env::temp_dir().join(format!("lumen-esm-query-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    fs::write(dir.join("helper.mjs"), "export const tag = 'helper';\n").unwrap();
    fs::write(
        dir.join("mod.mjs"),
        "import { tag } from './helper.mjs';\n\
         globalThis.__loads = (globalThis.__loads || 0) + 1;\n\
         export const count = globalThis.__loads;\n\
         export const helper = tag;\n\
         export const meta = [import.meta.url, import.meta.filename, import.meta.dirname];\n",
    )
    .unwrap();
    let dir_canonical = fs::canonicalize(&dir)
        .unwrap_or_else(|_| dir.clone())
        .to_string_lossy()
        .replace('\\', "/");
    let mod_path = format!("{dir_canonical}/mod.mjs");
    let entry = dir.join("entry.mjs");
    let entry_path = entry.to_string_lossy().replace('\\', "/");

    let mut runtime = Runtime::new();
    let mut module = runtime
        .eval_module(
            r#"
            globalThis.__loads = 0;
            const plain1 = await import("./mod.mjs");
            const plain2 = await import("./mod.mjs");
            const q1a = await import("./mod.mjs?i=1");
            const q1b = await import("./mod.mjs?i=1");
            const q2 = await import("./mod.mjs?i=2");
            const qMeta = await import("./mod.mjs?i=a/b#tag");
            export default JSON.stringify({
              plain: [plain1.count, plain2.count, plain1.helper],
              q1: [q1a.count, q1b.count, q1a.helper],
              q2: [q2.count, q2.helper],
              meta: qMeta.meta,
            });
            "#,
            &entry_path,
        )
        .unwrap();
    let _ = fs::remove_dir_all(&dir);

    let Value::Str(res) = module.get("default").unwrap() else {
        panic!("expected string result");
    };
    let expected = format!(
        r#"{{"plain":[1,1,"helper"],"q1":[2,2,"helper"],"q2":[3,"helper"],"meta":["file://{mod_path}?i=a/b#tag","{mod_path}","{dir_canonical}"]}}"#
    );
    assert_eq!(&*res, &expected);
}
