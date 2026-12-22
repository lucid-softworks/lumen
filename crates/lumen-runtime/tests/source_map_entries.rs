use lumen_runtime::Runtime;

#[test]
fn source_map_entries() {
    Runtime::new()
        .eval_module(
            r#"
            import { SourceMap } from "node:module";
            const sm = new SourceMap({version:3, sources:["a.js"], names:["foo"], mappings:"AAAAA,CAAC,E;EACD"});
            const a = sm.findEntry(0, 0), b = sm.findEntry(0, 1);
            if (a.name !== "foo" || a.originalSource !== "a.js" || a.originalColumn !== 0 ||
                b.name !== undefined || b.originalColumn !== 1 || b.generatedColumn !== 1) throw Error("segment");
            a.name = "changed";
            if (sm.findEntry(0, 0).name !== "foo" || sm.findEntry(0, 2).originalColumn !== 1 ||
                sm.findEntry(0, 3).originalSource !== undefined) throw Error("lookup");
            const next = sm.findEntry(1, 2);
            if (next.originalLine !== 1 || next.originalColumn !== 0) throw Error("line delta");
            "#,
            "source_map_entries.mjs",
        )
        .unwrap();
}
