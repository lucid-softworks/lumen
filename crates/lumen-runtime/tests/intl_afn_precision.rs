use lumen_runtime::Runtime;

#[test]
fn intl_afn_precision() {
    Runtime::new()
        .eval_module(
            r#"
            for (const [currency, digits] of [["AFN",0], ["JPY",0], ["USD",2]]) {
              const fmt = new Intl.NumberFormat("en-US", {style:"currency", currency});
              const opts = fmt.resolvedOptions();
              if (opts.minimumFractionDigits !== digits || opts.maximumFractionDigits !== digits ||
                  !fmt.format(12.34).endsWith(digits ? "12.34" : "12")) throw Error(currency);
            }
            const explicit = new Intl.NumberFormat("en-US", {style:"currency", currency:"AFN",
              minimumFractionDigits:2, maximumFractionDigits:2});
            if (!explicit.format(12.34).endsWith("12.34")) throw Error("precision override");
            "#,
            "intl_afn_precision.mjs",
        )
        .unwrap();
}
