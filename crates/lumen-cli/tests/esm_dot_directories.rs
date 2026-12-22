use std::{fs, process::Command};

#[test]
fn esm_dot_directories() {
    let root =
        std::env::temp_dir().join(format!("lumen-esm_dot_directories-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("main.cjs"),
        r#"
;(async()=>{
  for (const specifier of ['.', '..', './missing.mjs']) {
    try { await import(specifier) }
    catch (error) { console.log(specifier,error.code === 'ERR_UNSUPPORTED_DIR_IMPORT') }
  }
})()
    "#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .current_dir(&root)
        .arg("main.cjs")
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [". true", ".. true", "./missing.mjs false"]
    );
}
