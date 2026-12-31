#[test]
fn deno_matches_bun_global_and_eval_arguments_cannot_grant_access() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args(["-e", r#"
for (const key of ["Bun", "Deno"]) {
  const d = Object.getOwnPropertyDescriptor(globalThis, key);
  if (!d.writable || !d.configurable || d.enumerable || typeof d.value !== "object") throw Error(key);
}
console.log(Deno.args.join(","));
try { Deno.env.get("PATH"); } catch (e) { console.log(e.name); }
"#, "--allow-env=PATH", "second"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .collect::<Vec<_>>(),
        ["--allow-env=PATH,second", "NotCapable"]
    );
}
