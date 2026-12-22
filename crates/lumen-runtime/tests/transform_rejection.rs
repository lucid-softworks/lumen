use lumen_runtime::Runtime;

#[test]
fn transform_rejection() {
    Runtime::new()
        .eval_module(
            r#"
            const reason = Error("boom");
            for (const transformer of [
              { transform() { throw reason; } },
              { async transform() { await 0; throw reason; } },
              { flush() { return Promise.reject(reason); } }
            ]) {
              const source = new ReadableStream({start(c) { c.enqueue("a"); c.close(); }});
              const sink = new WritableStream();
              const result = source.pipeThrough(new TransformStream())
                .pipeThrough(new TransformStream(transformer)).pipeTo(sink);
              if (await result.catch(e => e) !== reason) throw Error("wrong reason");
            }
            "#,
            "transform_rejection.mjs",
        )
        .unwrap();
}
