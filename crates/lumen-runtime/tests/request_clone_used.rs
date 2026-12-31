use lumen_runtime::Runtime;

#[test]
fn request_clone_rejects_consumed_bodies() {
    Runtime::new()
        .eval_module(
            r#"
            const url = "https://example.test/";
            for (const body of ["hello", ""]) {
                const request = new Request(url, { method: "POST", body });
                const copy = request.clone();
                if (await request.text() !== body || await copy.text() !== body)
                    throw Error("a fresh clone must have a readable body");
                let rejected = false;
                try { request.clone(); } catch (error) { rejected = error instanceof TypeError; }
                if (!rejected) throw Error("cloned a consumed body");
            }
            const get = new Request(url);
            await get.text();
            if (get.clone().body !== null) throw Error("a null body should remain cloneable");
            "#,
            "request-clone-used.mjs",
        )
        .unwrap();
}
