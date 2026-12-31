use lumen_runtime::Runtime;

#[test]
fn postgres_factory() {
    Runtime::new()
        .eval_module(
            r#"
            const { postgres } = Bun;
            const url = process.env.TEST_DATABASE_URL || "postgres://localhost/test";
            const client = postgres(url);
            if (typeof client !== "function" || client === postgres || client.options.adapter !== "postgres")
              throw Error("factory");
            if (typeof postgres.unsafe !== "function" || typeof postgres`select 1`.then !== "function")
              throw Error("default tag");
            try {
              if (process.env.TEST_DATABASE_URL) {
                const [row] = await client`select ${"example"}::text as value`;
                if (row.value !== "example") throw Error("query");
                const [again] = await client`select 42 as answer`;
                if (again.answer !== 42) throw Error("reuse");
              }
            } finally { await client.close(); }
            if (postgres._closed) throw Error("default client closed");
            "#,
            "postgres_factory.mjs",
        )
        .unwrap();
}
