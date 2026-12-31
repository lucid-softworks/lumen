use std::process::Command;

#[test]
fn spawn_sync_binding() {
    let result = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args(["-e", r#"
            const binding = process.binding("spawn_sync");
            if (binding !== process.binding("spawn_sync")) throw Error("binding identity");
            const opts = {file:process.execPath, args:[process.execPath, "-e", "console.log(process.env.MARK)"],
              envPairs:["MARK=a=b"], stdio:[{type:"ignore"},{type:"pipe"},{type:"pipe"}]};
            const result = binding.spawn(opts);
            if (result.status !== 0 || !Buffer.isBuffer(result.output[1])) throw Error("spawn");
            console.log(result.output[1].toString().trim());
            if (binding.spawn({...opts, file:"./missing-child-357"}).error !== -2) throw Error("ENOENT");
        "#]).output().unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(String::from_utf8(result.stdout).unwrap().trim(), "a=b");
}
