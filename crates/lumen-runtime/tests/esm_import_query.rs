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
         export const helper = tag;\n",
    )
    .unwrap();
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
            export default JSON.stringify({
              plain: [plain1.count, plain2.count, plain1.helper],
              q1: [q1a.count, q1b.count, q1a.helper],
              q2: [q2.count, q2.helper],
            });
            "#,
            &entry_path,
        )
        .unwrap();
    let _ = fs::remove_dir_all(&dir);

    let Value::Str(res) = module.get("default").unwrap() else {
        panic!("expected string result");
    };
    assert_eq!(
        &*res,
        r#"{"plain":[1,1,"helper"],"q1":[2,2,"helper"],"q2":[3,"helper"]}"#
    );
}
