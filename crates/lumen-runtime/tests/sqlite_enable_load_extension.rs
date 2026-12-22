use lumen_runtime::{Runtime, Value};

#[test]
fn database_sync_enable_load_extension_false() {
    let mut runtime = Runtime::new();
    let mut module = runtime
        .eval_module(
            r#"
            import { DatabaseSync } from "node:sqlite";

            const db = new DatabaseSync(":memory:", { allowExtension: true });
            db.enableLoadExtension(false);
            db.close();

            const dbDefault = new DatabaseSync(":memory:");
            dbDefault.enableLoadExtension(false);
            let disabledErr;
            try {
              dbDefault.enableLoadExtension(true);
            } catch (e) {
              disabledErr = e.message;
            }
            let typeErr;
            try {
              dbDefault.enableLoadExtension(1);
            } catch (e) {
              typeErr = e.name;
            }
            dbDefault.close();
            let closedErr;
            try {
              dbDefault.enableLoadExtension(false);
            } catch (e) {
              closedErr = e.message;
            }

            export default JSON.stringify({ disabledErr, typeErr, closedErr });
            "#,
            "sqlite-enable-load-extension.mjs",
        )
        .unwrap();
    let Value::Str(res) = module.get("default").unwrap() else {
        panic!("expected string result");
    };
    assert_eq!(
        &*res,
        r#"{"disabledErr":"Cannot enable extension loading because it was disabled at database creation.","typeErr":"TypeError","closedErr":"database is not open"}"#
    );
}
