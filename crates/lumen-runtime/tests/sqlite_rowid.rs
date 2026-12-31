#![cfg(unix)]

use lumen_runtime::Runtime;

#[test]
fn sqlite_rowid() {
    Runtime::new()
        .eval_module(
            r#"
            import { DatabaseSync } from "node:sqlite";
            const db = new DatabaseSync(":memory:");
            db.exec("CREATE TABLE r(id INTEGER PRIMARY KEY)");
            const stmt = db.prepare("INSERT INTO r VALUES (?)");
            for (const id of [1, 9007199254740991, 9007199254740993n, -9007199254740993n]) {
              if (stmt.run(id).lastInsertRowid !== id) throw Error("incorrect row ID");
            }
            stmt.setReadBigInts(true);
            if (stmt.run(2).lastInsertRowid !== 2n) throw Error("expected bigint");
            db.close();
            "#,
            "sqlite_rowid.mjs",
        )
        .unwrap();
}
