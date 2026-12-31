#![cfg(unix)]

use lumen_runtime::{Runtime, Value};

#[test]
fn runtime_drop_releases_sqlite_handles_and_rolls_back_unfinished_work() {
    let dir = std::env::temp_dir().join(format!("lumen-sqlite-drop-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = format!("{:?}", dir.join("fixture.sqlite").to_string_lossy());

    let result = (|| -> Result<bool, String> {
        {
            let mut runtime = Runtime::new();
            let source = r#"
                import sqlite from "node:sqlite";
                const db = new sqlite.DatabaseSync(FIXTURE_PATH);
                db.exec("CREATE TABLE items (value INTEGER)");
                db.exec("BEGIN IMMEDIATE");
                const insert = db.prepare("INSERT INTO items VALUES (?)");
                insert.run(7);
                export { db, insert };
            "#
            .replace("FIXTURE_PATH", &path);
            runtime.eval_module(&source, "sqlite-with-open-transaction.mjs")?;
        }
        let mut runtime = Runtime::new();
        let source = r#"
            import sqlite from "node:sqlite";
            const db = new sqlite.DatabaseSync(FIXTURE_PATH);
            db.exec("INSERT INTO items VALUES (9)");
            const values = db.prepare("SELECT value FROM items ORDER BY value")
                .all().map(row => row.value).join(",");
            db.close();
            export default values;
        "#
        .replace("FIXTURE_PATH", &path);
        let mut module = runtime.eval_module(&source, "sqlite-after-drop.mjs")?;
        Ok(matches!(module.get("default").unwrap(), Value::Str(s) if &*s == "9"))
    })();

    std::fs::remove_dir_all(&dir).unwrap();
    assert!(result.expect("SQLite fixture"));
}
