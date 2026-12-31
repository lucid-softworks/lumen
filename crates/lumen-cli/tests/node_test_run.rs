use std::{fs, process::Command};

#[test]
fn test_run_exports_and_reports_isolated_files() {
    let dir = std::env::temp_dir().join(format!("lumen-test-run-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("pass.test.cjs"),
        "require('node:test')('pass', async () => console.log('ran'));",
    )
    .unwrap();
    fs::write(
        dir.join("fail.test.cjs"),
        "require('node:test')('fail', () => { throw Error('oops') });",
    )
    .unwrap();
    fs::write(
        dir.join("runner.mjs"),
        r#"
import { run } from 'node:test';
const stream = run({files: ['pass.test.cjs', 'fail.test.cjs']});
stream.on('test:stdout', ({message}) => console.log(message.trim()));
stream.on('test:pass', data => console.log('pass', data.testNumber));
stream.on('test:fail', data => console.log('fail', data.testNumber));
stream.on('data', ({type, data}) => {
  if (type === 'test:plan') console.log('plan', data.count);
});
stream.on('end', () => console.log('done'));
"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&dir)
        .arg("runner.mjs")
        .output()
        .unwrap();
    fs::remove_dir_all(dir).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "ran\npass 1\nfail 2\nplan 2\ndone\n",
        "{output:?}"
    );
}
