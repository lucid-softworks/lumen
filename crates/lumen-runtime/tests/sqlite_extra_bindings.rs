#![cfg(unix)]

use lumen_runtime::Runtime;

#[test]
fn sqlite_extra_bindings() {
    Runtime::new()
        .eval_module(
            r#"
            import { DatabaseSync } from "node:sqlite";
            const db = new DatabaseSync(":memory:");
            db.exec("CREATE TABLE t(a)");
            const insert = db.prepare("INSERT INTO t VALUES (42)");
            const select = db.prepare("SELECT count(*) AS n FROM t");
            for (const call of [() => insert.run(5), () => select.get(0), () => select.all(null),
                                () => select.iterate(1).next(), () => insert.run({x: 1})]) {
              try { call(); } catch (e) { if (e.message === "column index out of range") continue; throw e; }
              throw Error("accepted excess bindings");
            }
            if (select.get().n !== 0) throw Error("unexpected insert");
            insert.run();
            if (select.get().n !== 1) throw Error("failed reuse");
            db.close();
            "#,
            "sqlite_extra_bindings.mjs",
        )
        .unwrap();
}
