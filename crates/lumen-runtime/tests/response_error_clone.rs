use lumen_runtime::Runtime;

#[test]
fn response_clone_preserves_network_error() {
    Runtime::new()
        .eval_module(
            r#"
            const response = Response.error();
            const copy = response.clone();
            if (copy === response || copy.type !== "error" || copy.status !== 0 ||
                copy.ok || copy.body !== null)
                throw Error("wrong network error clone");
            let rejected = false;
            try { new Response(null, { status: 0 }); }
            catch (error) { rejected = error instanceof RangeError; }
            if (!rejected) throw Error("public constructor accepted status zero");
            const ordinary = new Response("ok", { status: 201 }).clone();
            if (ordinary.status !== 201 || await ordinary.text() !== "ok")
                throw Error("ordinary response did not clone");
            "#,
            "response-error-clone.mjs",
        )
        .unwrap();
}
