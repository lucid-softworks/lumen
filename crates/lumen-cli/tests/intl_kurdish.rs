#[test]
fn kurdish_locale_support_depends_on_service() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
        .args(["-e",r#"
const assert = require("node:assert");
const languages = ["ku", "ckb"];
for (const service of [Intl.NumberFormat, Intl.DateTimeFormat]) {
  assert.deepStrictEqual(service.supportedLocalesOf(languages), languages);
}
assert.deepStrictEqual(Intl.Collator.supportedLocalesOf(languages), ["ku"]);
assert.strictEqual(new Intl.Collator(["ckb","ku"]).resolvedOptions().locale, "ku");
const collator = new Intl.Collator("ku", {sensitivity: "base"});
assert(collator.compare("c", "ç") < 0 && collator.compare("ç", "d") < 0);
const date = Date.UTC(2023,2,5);
for (const [language,number,short,month,weekday] of [
  ["ku","12.345,67","05.03.2023","adar","yekşem"],
  ["ckb","١٢٬٣٤٥٫٦٧","٥/٣/٢٠٢٣","ئازار","یەکشەممە"]
]) {
  const format = options => new Intl.DateTimeFormat(language,{timeZone:"UTC", ...options}).format(date);
  assert.strictEqual(new Intl.NumberFormat(language).format(12345.67), number);
  assert.strictEqual(format({}), short);
  assert.strictEqual(format({month:"long"}), month);
  assert.strictEqual(format({weekday:"long"}), weekday);
}
console.log("ok");
"#]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"ok\n");
}
