use lumen_runtime::Runtime;

#[test]
fn postgres_array_results() {
    if std::env::var_os("TEST_DATABASE_URL").is_none() {
        return;
    }
    Runtime::new()
        .eval_module(
            r#"
            const sql = new Bun.SQL(process.env.TEST_DATABASE_URL);
            try {
                await sql`CREATE DOMAIN pg_temp.lumen_kind AS text`;
                const [row] = await sql`SELECT ARRAY['a,b','NULL',NULL,'','a"b']::pg_temp.lumen_kind[] AS custom,
                    ARRAY[['a','b'],['c','d']]::text[] AS standard, '{a,b}'::text AS plain`;
                if (JSON.stringify(row.custom) !== JSON.stringify(["a,b","NULL",null,"",'a"b']) ||
                    JSON.stringify(row.standard) !== '[["a","b"],["c","d"]]' || row.plain !== "{a,b}")
                    throw Error(JSON.stringify(row));
                const values = await sql`SELECT ARRAY['a','b']::pg_temp.lumen_kind[], ARRAY[]::text[]`.values();
                if (JSON.stringify(values[0]) !== '[["a","b"],[]]') throw Error(JSON.stringify(values));
            } finally { await sql.close(); }
            "#,
            "postgres_array_results.mjs",
        )
        .unwrap();
}
