use std::fs;

use lumen_runtime::{Runtime, Value};

#[test]
fn dynamic_import_preserves_query_in_module_identity() {
    let dir = std::env::temp_dir()
        .join(format!("lumen-esm-query-{}", std::process::id()))
        .join("project#1");
    let _ = fs::remove_dir_all(dir.parent().unwrap());
    fs::create_dir_all(&dir).unwrap();

    fs::write(dir.join("helper.mjs"), "export const tag = 'helper';\n").unwrap();
    fs::write(
        dir.join("mod.mjs"),
        "import { tag } from './helper.mjs';\n\
         globalThis.__loads = (globalThis.__loads || 0) + 1;\n\
         export const count = globalThis.__loads;\n\
         export const helper = tag;\n\
         export const meta = [import.meta.url, import.meta.filename, import.meta.dirname];\n\
         export const loadHelper = () => import('./helper.mjs');\n",
    )
    .unwrap();
    let dir_canonical = fs::canonicalize(&dir)
        .unwrap_or_else(|_| dir.clone())
        .to_string_lossy()
        .replace('\\', "/");
    let mod_path = format!("{dir_canonical}/mod.mjs");
    let entry_path = format!("{dir_canonical}/entry.mjs");

    let mut runtime = Runtime::new();
    let mut module = runtime
        .eval_module(
            r#"
            import { tag as staticTag } from "./helper.mjs";
            globalThis.__loads = 0;
            const entryUrl = new URL(import.meta.url);
            const entryMeta = [entryUrl.pathname.endsWith("/project%231/entry.mjs"), import.meta.filename, import.meta.dirname];
            const sibling = await import("./helper.mjs");
            const plain1 = await import("./mod.mjs");
            const plain2 = await import("./mod.mjs");
            const q1a = await import("./mod.mjs?i=1");
            const q1b = await import("./mod.mjs?i=1");
            const q2 = await import("./mod.mjs?i=2");
            const qMeta = await import("./mod.mjs?i=a/b#tag");
            const fromQuery = await qMeta.loadHelper();
            const parsedUrl = new URL(qMeta.meta[0]);
            export default JSON.stringify({
              entryMeta,
              staticTag,
              siblingTag: sibling.tag,
              fromQueryTag: fromQuery.tag,
              plain: [plain1.count, plain2.count, plain1.helper],
              q1: [q1a.count, q1b.count, q1a.helper],
              q2: [q2.count, q2.helper],
              urlParts: [parsedUrl.pathname.endsWith("/project%231/mod.mjs"), parsedUrl.search, parsedUrl.hash],
              fsMeta: [qMeta.meta[1], qMeta.meta[2]],
            });
            "#,
            &entry_path,
        )
        .unwrap();
    let _ = fs::remove_dir_all(dir.parent().unwrap());

    let Value::Str(res) = module.get("default").unwrap() else {
        panic!("expected string result");
    };
    let expected = format!(
        r##"{{"entryMeta":[true,"{entry_path}","{dir_canonical}"],"staticTag":"helper","siblingTag":"helper","fromQueryTag":"helper","plain":[1,1,"helper"],"q1":[2,2,"helper"],"q2":[3,"helper"],"urlParts":[true,"?i=a/b","#tag"],"fsMeta":["{mod_path}","{dir_canonical}"]}}"##
    );
    assert_eq!(&*res, &expected);
}
