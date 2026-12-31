use lumen_runtime::Runtime;

#[test]
fn v8_dom_exception() {
    Runtime::new()
        .eval_module(
            r#"
            import { serialize, deserialize } from "node:v8";
            for (const error of [new DOMException("detail", "AbortError"), AbortSignal.abort().reason]) {
              const [copy, again] = deserialize(serialize([error, error]));
              if (!(copy instanceof DOMException) || copy === error || copy !== again ||
                  copy.name !== error.name || copy.message !== error.message) throw Error("round trip");
            }
            "#,
            "v8_dom_exception.mjs",
        )
        .unwrap();
}
