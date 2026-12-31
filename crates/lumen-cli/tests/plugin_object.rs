use std::{fs, process::Command};

#[test]
fn plugin_object_is_the_cached_default_export() {
    let root = std::env::temp_dir().join(format!("lumen-plugin-object-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    fs::write(root.join("test.yml"), "name: Tom\nage: 10\n").unwrap();
    fs::write(
        root.join("main.mjs"),
        r#"
        const record = {name:"Tom", age:10, getAge() { return this.age; }};
        record.self = record;
        let calls = 0;
        Bun.plugin({name:"yaml", setup(b) {
          b.onLoad({filter:/\.yml$/}, () => {
            calls++;
            return {loader:"object", exports:record};
          });
        }});
        const {default: value} = await import("./test.yml");
        const again = await import("./test.yml");
        if (again.default !== value || require("./test.yml") !== value) throw Error("lost identity");
        console.log(value === record, value.self === value, value.name, value.getAge(), calls);
    "#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .arg("main.mjs")
        .current_dir(&root)
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        "true true Tom 10 1"
    );
}
