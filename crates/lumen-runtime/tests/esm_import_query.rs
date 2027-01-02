use std::fs;

use lumen_runtime::{Runtime, Value};

#[test]
fn dynamic_import_preserves_query_in_module_identity() {
    let base = std::env::temp_dir().join(format!("lumen-esm-query-{}", std::process::id()));
    let dir = base.join("project#1");
    let lit_dir = base.join("project%231");
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir_all(&lit_dir).unwrap();
    fs::create_dir_all(dir.join("a")).unwrap();
    fs::write(dir.join("a/b.mjs"), "export default 'nested';").unwrap();
    fs::write(dir.join("a%2Fb.mjs"), "export default 'literal';").unwrap();

    fs::write(dir.join("helper.mjs"), "export const tag = 'helper';\n").unwrap();
    fs::write(
        dir.join("mod.mjs"),
        "import { tag } from './helper.mjs';\n\
         globalThis.__loads = (globalThis.__loads || 0) + 1;\n\
         export const count = globalThis.__loads;\n\
         export const helper = tag;\n\
         export const kind = 'hash';\n\
         export const meta = [import.meta.url, import.meta.filename, import.meta.dirname];\n\
         export const loadHelper = () => import('./helper.mjs');\n",
    )
    .unwrap();
    fs::write(
        lit_dir.join("mod.mjs"),
        "export const kind = 'literal-percent';\n\
         export const meta = [import.meta.url, import.meta.filename, import.meta.dirname];\n",
    )
    .unwrap();
    // Windows gives a verbatim path here, and modules have an ordinary one.
    let dir_canonical = fs::canonicalize(&dir)
        .unwrap_or_else(|_| dir.clone())
        .to_string_lossy()
        .replace('\\', "/")
        .replace("//?/", "");
    let lit_dir_canonical = fs::canonicalize(&lit_dir)
        .unwrap_or_else(|_| lit_dir.clone())
        .to_string_lossy()
        .replace('\\', "/")
        .replace("//?/", "");
    let mod_path = format!("{dir_canonical}/mod.mjs");
    let lit_mod_path = format!("{lit_dir_canonical}/mod.mjs");
    let entry_path = format!("{dir_canonical}/entry.mjs");

    let mut runtime = Runtime::new();
    let mut module = runtime
        .eval_module(
            r#"
            import { tag as staticTag } from "./helper.mjs";
            globalThis.__loads = 0;
            const entryUrl = new URL(import.meta.url);
            const entryMeta = [entryUrl.pathname.endsWith("/project%231/entry.mjs"), import.meta.filename, import.meta.dirname];
            const base = import.meta.url.slice(0, -9);
            for (const slash of ["%2F", "%2f"]) {
              let rejected = false;
              try { await import(base + "a" + slash + "b.mjs?i=1"); }
              catch { rejected = true; }
              if (!rejected) throw Error("accepted " + slash);
            }
            const literal = await import(base + "a%252Fb.mjs?i=%2F");
            if (literal.default !== "literal") throw Error("decoded twice");
            const sibling = await import("./helper.mjs");
            const plain1 = await import("./mod.mjs");
            const plain2 = await import("./mod.mjs");
            const q1a = await import("./mod.mjs?i=1");
            const q1b = await import("./mod.mjs?i=1");
            const q2 = await import("./mod.mjs?i=2");
            const qMeta = await import("./mod.mjs?i=a/b#tag");
            const spaced = await import("./mod.mjs?q=a b");
            const escaped = await import("./mod.mjs?q=a%20b");
            if (spaced !== escaped || spaced === q2 || !spaced.meta[0].endsWith("?q=a%20b"))
              throw Error("noncanonical query: " + spaced.meta[0]);
            const mixed = await import("./mod.mjs?q='é#é ' `#");
            const suffix = "?q=%27%C3%A9#%C3%A9%20'%20%60#";
            if (!mixed.meta[0].endsWith(suffix) || mixed !== await import(base + "mod.mjs" + suffix))
              throw Error("noncanonical fragment: " + mixed.meta[0]);
            const again = await import(qMeta.meta[0]);
            const fromQuery = await qMeta.loadHelper();
            const parsedUrl = new URL(qMeta.meta[0]);
            const litMod = await import("../project%231/mod.mjs");
            const litAgain = await import(litMod.meta[0]);
            const litParsed = new URL(litMod.meta[0]);
            export default JSON.stringify({
              entryMeta,
              staticTag,
              siblingTag: sibling.tag,
              fromQueryTag: fromQuery.tag,
              sameReimport: again === qMeta,
              plain: [plain1.count, plain2.count, plain1.helper],
              q1: [q1a.count, q1b.count, q1a.helper],
              q2: [q2.count, q2.helper],
              urlParts: [parsedUrl.pathname.endsWith("/project%231/mod.mjs"), parsedUrl.search, parsedUrl.hash],
              fsMeta: [qMeta.meta[1].replace(/\\/g, "/"), qMeta.meta[2].replace(/\\/g, "/")],
              litDistinct: litMod !== plain1 && litAgain === litMod,
              litKind: litMod.kind,
              litUrlEndsWith: litParsed.pathname.endsWith("/project%25231/mod.mjs"),
              litFilename: litMod.meta[1].replace(/\\/g, "/"),
            });
            "#,
            &entry_path,
        )
        .unwrap();
    let _ = fs::remove_dir_all(&base);

    let Value::Str(res) = module.get("default").unwrap() else {
        panic!("expected string result");
    };
    let expected = format!(
        r##"{{"entryMeta":[true,"{entry_path}","{dir_canonical}"],"staticTag":"helper","siblingTag":"helper","fromQueryTag":"helper","sameReimport":true,"plain":[1,1,"helper"],"q1":[2,2,"helper"],"q2":[3,"helper"],"urlParts":[true,"?i=a/b","#tag"],"fsMeta":["{mod_path}","{dir_canonical}"],"litDistinct":true,"litKind":"literal-percent","litUrlEndsWith":true,"litFilename":"{lit_mod_path}"}}"##
    );
    assert_eq!(&*res, &expected);
}

#[test]
fn fragments_and_literal_hashes_have_distinct_keys_in_both_orders() {
    let dir = std::env::temp_dir().join(format!("lumen-fragment-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    for name in ["a.mjs", "a.mjs#x.mjs"] {
        fs::write(
            dir.join(name),
            format!("export default '{name}'; export const file = import.meta.filename;"),
        )
        .unwrap();
    }
    for reverse in [false, true] {
        let mut runtime = Runtime::new();
        runtime.eval_module(&format!(r##"
            const base = new URL("./a.mjs", import.meta.url).href;
            const plain = () => import(base + "#x.mjs");
            const literal = () => import(base + "%23x.mjs");
            const [a, b] = {reverse} ? [await literal(), await plain()] : [await plain(), await literal()];
            const [first, second] = {reverse} ? [b, a] : [a, b];
            if (first.default !== 'a.mjs' || second.default !== 'a.mjs#x.mjs' ||
                !first.file.replace(/\\/g, '/').endsWith('/a.mjs') ||
                !second.file.replace(/\\/g, '/').endsWith('/a.mjs#x.mjs'))
                throw Error('module cache collision');
        "##), &dir.join("entry.mjs").to_string_lossy()).unwrap();
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn malformed_percent_and_invalid_utf8_file_urls_reject() {
    let dir = std::env::temp_dir().join(format!("lumen-bad-pct-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    for name in ["%ZZ.mjs", "%FF.mjs"] {
        fs::write(dir.join(name), format!("export default '{name}';")).unwrap();
    }
    let mut runtime = Runtime::new();
    runtime
        .eval_module(
            r#"
            const base = new URL("./", import.meta.url).href;
            for (const bad of ["%ZZ.mjs", "%FF.mjs", "%2.mjs", "trail%"]) {
              let rejected = false;
              try {
                await import(base + bad);
              } catch {
                rejected = true;
              }
              if (!rejected) throw Error("accepted malformed file URL: " + bad);
            }
            const zz = await import(base + "%25ZZ.mjs");
            const ff = await import(base + "%25FF.mjs");
            if (zz.default !== "%ZZ.mjs" || ff.default !== "%FF.mjs") {
              throw Error("literal percent filenames failed: " + zz.default + "," + ff.default);
            }
            "#,
            &dir.join("entry.mjs").to_string_lossy(),
        )
        .unwrap();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn package_imports_preserve_exact_keys_with_query_or_hash() {
    let dir = std::env::temp_dir().join(format!("lumen-pkg-imports-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("package.json"),
        r##"{"imports":{"#foo":"./a.mjs","#foo?bar":"./b.mjs","#foo#baz":"./c.mjs"}}"##,
    )
    .unwrap();
    fs::write(dir.join("a.mjs"), "export default 1;").unwrap();
    fs::write(dir.join("b.mjs"), "export default 2;").unwrap();
    fs::write(dir.join("c.mjs"), "export default 3;").unwrap();
    let mut runtime = Runtime::new();
    runtime
        .eval_module(
            r##"
            const foo = await import("#foo");
            const query = await import("#foo?bar");
            const hash = await import("#foo#baz");
            if (foo.default !== 1 || query.default !== 2 || hash.default !== 3) {
              throw Error("wrong package import target: " + [foo.default, query.default, hash.default]);
            }
            let rejected = false;
            try {
              await import("#foo?missing");
            } catch {
              rejected = true;
            }
            if (!rejected) throw Error("accepted unmapped package import #foo?missing");
            "##,
            &dir.join("entry.mjs").to_string_lossy(),
        )
        .unwrap();
    let _ = fs::remove_dir_all(&dir);
}
