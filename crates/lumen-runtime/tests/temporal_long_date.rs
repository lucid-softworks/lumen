use lumen_runtime::Runtime;

#[test]
fn temporal_long_date() {
    Runtime::new()
        .eval_module(
            r#"
            const date = Temporal.PlainDate.from("2024-12-25");
            const options = {calendar:"gregory",year:"numeric",month:"long",day:"numeric"};
            for (const locale of ["zh-CN", "ja-JP"]) {
                const text = date.toLocaleString(locale, options);
                if (text !== "2024年12月25日") throw Error(locale + " " + text);
                const fmt = new Intl.DateTimeFormat(locale, options);
                if (fmt.formatToParts(date).map(p => p.value).join("") !== text) throw Error("parts");
            }
            const ym = Temporal.PlainYearMonth.from({calendar:"gregory",year:2026,month:10});
            if (ym.toLocaleString("en-US",{calendar:"gregory",era:"short"}) !== "10/2026 AD")
                throw Error("era control");
            "#,
            "temporal_long_date.mjs",
        )
        .unwrap();
}
