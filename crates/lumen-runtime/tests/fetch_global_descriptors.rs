use lumen_runtime::Runtime;

#[test]
fn fetch_global_descriptors() {
    Runtime::new()
        .eval_module(
            r#"
for (const name of ["Headers", "Request", "Response", "FormData"]) {
  const d = Object.getOwnPropertyDescriptor(globalThis, name);
  if (d.value !== globalThis[name] || !d.writable || !d.configurable ||
      d.enumerable || Object.keys(globalThis).includes(name)) throw Error(name);
}
            "#,
            "fetch_global_descriptors.mjs",
        )
        .unwrap();
}
