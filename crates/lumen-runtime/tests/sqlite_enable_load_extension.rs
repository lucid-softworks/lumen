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
            let unsupportedErr;
            try {
              db.enableLoadExtension(true);
            } catch (e) {
              unsupportedErr = e.message;
            }
            db.close();

            const opts = { allowExtension: false };
            const dbMutated = new DatabaseSync(":memory:", opts);
            opts.allowExtension = true;
            let mutatedCode;
            try {
              dbMutated.enableLoadExtension(true);
            } catch (e) {
              mutatedCode = e.code;
            }
            dbMutated.close();

            const dbDefault = new DatabaseSync(":memory:");
            dbDefault.enableLoadExtension(false);
            let disabledErr;
            let disabledCode;
            try {
              dbDefault.enableLoadExtension(true);
            } catch (e) {
              disabledErr = e.message;
              disabledCode = e.code;
            }
            let typeErr;
            let typeCode;
            try {
              dbDefault.enableLoadExtension(1);
            } catch (e) {
              typeErr = e.name;
              typeCode = e.code;
            }
            dbDefault.close();
            let closedErr;
            try {
              dbDefault.enableLoadExtension(false);
            } catch (e) {
              closedErr = e.message;
            }

            export default JSON.stringify({
              unsupportedErr,
              mutatedCode,
              disabledErr,
              disabledCode,
              typeErr,
              typeCode,
              closedErr,
            });
            "#,
            "sqlite-enable-load-extension.mjs",
        )
        .unwrap();
    let Value::Str(res) = module.get("default").unwrap() else {
        panic!("expected string result");
    };
    assert_eq!(
        &*res,
        r#"{"unsupportedErr":"Enabling extension loading is not supported on DatabaseSync.","mutatedCode":"ERR_INVALID_STATE","disabledErr":"Cannot enable extension loading because it was disabled at database creation.","disabledCode":"ERR_INVALID_STATE","typeErr":"TypeError","typeCode":"ERR_INVALID_ARG_TYPE","closedErr":"database is not open"}"#
    );
}
