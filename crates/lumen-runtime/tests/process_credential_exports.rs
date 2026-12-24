#![cfg(unix)]

use lumen_runtime::{Runtime, Value};

#[test]
fn node_process_exports_the_posix_credential_functions_by_name() {
    let mut runtime = Runtime::new();
    let mut module = runtime
        .eval_module(
            r#"
import process, {
    getuid, geteuid, getgid, getegid, getgroups,
    setuid, seteuid, setgid, setegid, setgroups, initgroups,
} from "node:process";

const named = {
    getuid, geteuid, getgid, getegid, getgroups,
    setuid, seteuid, setgid, setegid, setgroups, initgroups,
};
export default Object.keys(named)
    .filter(name => typeof named[name] !== "function" || named[name] !== process[name])
    .join(",");
"#,
            "process-credential-exports.mjs",
        )
        .unwrap();
    let Value::Str(wrong) = module.get("default").unwrap() else {
        panic!("the module exports a string");
    };
    assert_eq!(&*wrong, "", "names that are not the process function");
}
