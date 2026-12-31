use lumen_runtime::Runtime;

#[test]
fn fetch_integrity() {
    Runtime::new()
        .eval_module(
            r#"
            const good = "sha256-UNhY4JhezH9gQYqvDMWrWH9CwlcKiECVqejMrND2VFw=";
            const sha384 = "sha384-/u6/iE9tq+bsqNaONz1r5IjNql63ZOiVKQM2/+n/lpaG8qnTYumou93257LhRV8t";
            const sha512 = "sha512-O7Eu2jwpjbXeJVl/VNkk8uF+eKJq2JU+2CGO5oLwu76QIeLzAJ0VLJEb8fJexoOpAnFBZnZ6+9jlvQ+wEk7Lig==";
            const bad = "sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
            const server = Bun.serve({hostname:"127.0.0.1", port:0, fetch() { return new Response("example"); }});
            const custom = {dispatch(_, h) {
              h.onHeaders(200, [], () => {}, "OK");
              for (const part of ["exa","mple"]) h.onData(new TextEncoder().encode(part));
              h.onComplete();
            }};
            try {
              for (const dispatcher of [undefined, custom]) {
                for (const integrity of [good, sha384, sha512, bad + " " + good]) {
                  const req = new Request(server.url.href, {integrity}).clone();
                  const res = await fetch(req, {dispatcher});
                  if (req.integrity !== integrity || res.bodyUsed || await res.text() !== "example") throw Error("verified response");
                }
                for (const integrity of [bad, good + " " + sha512.replace("O7", "AA")]) {
                  try { await fetch(server.url.href, {integrity, dispatcher}); throw Error("accepted mismatch"); }
                  catch (err) { if (!(err instanceof TypeError) || err.cause?.message !== "integrity mismatch") throw err; }
                }
              }
            } finally { server.stop(true); }
            "#,
            "fetch_integrity.mjs",
        )
        .unwrap();
}
