//! dateStyle, the numeric default and weekday names follow each locale's CLDR data.
#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn date_style_follows_locale_order() {
    let source = r#"
        function checkEval(v, want) { if (String(v) !== want) throw Error("got " + String(v) + ", expected " + want); }
        const d = Date.UTC(2024, 0, 5, 12);
        const fmt = (loc, style) => new Intl.DateTimeFormat(loc, { dateStyle: style, timeZone: "UTC" }).format(d);
        checkEval(fmt("en-GB", "short"), "05/01/2024");
        checkEval(fmt("en-GB", "medium"), "5 Jan 2024");
        checkEval(fmt("en-GB", "long"), "5 January 2024");
        checkEval(fmt("en-GB", "full"), "Friday, 5 January 2024");
        checkEval(fmt("fr-FR", "short"), "05/01/2024");
        checkEval(fmt("fr-FR", "medium"), "5 janv. 2024");
        checkEval(fmt("fr-FR", "full"), "vendredi 5 janvier 2024");
        checkEval(fmt("de-DE", "short"), "05.01.24");
        checkEval(fmt("de-DE", "medium"), "05.01.2024");
        checkEval(fmt("es-ES", "short"), "5/1/24");
        checkEval(fmt("es-ES", "long"), "5 de enero de 2024");
        checkEval(fmt("it-IT", "short"), "05/01/24");
        checkEval(fmt("pt-BR", "medium"), "5 de jan. de 2024");
        checkEval(fmt("nl-NL", "short"), "05-01-2024");
        checkEval(fmt("ko-KR", "long"), "2024년 1월 5일");
        checkEval(fmt("ja-JP", "medium"), "2024/01/05");
        checkEval(fmt("en-US", "short"), "1/5/24");
        checkEval(fmt("en-US", "medium"), "Jan 5, 2024");
        checkEval(fmt("en-US", "long"), "January 5, 2024");
        checkEval(fmt("en-US", "full"), "Friday, January 5, 2024");
        checkEval(new Date(d).toLocaleDateString("en-GB", { timeZone: "UTC" }), "05/01/2024");
        checkEval(new Date(d).toLocaleDateString("en-US", { timeZone: "UTC" }), "1/5/2024");
        checkEval(new Date(d).toLocaleDateString("ru-RU", { timeZone: "UTC" }), "05.01.2024");
        const parts = new Intl.DateTimeFormat("en-GB", { dateStyle: "full", timeZone: "UTC" });
        checkEval(parts.formatToParts(d).map(p => p.value).join(""), "Friday, 5 January 2024");
        checkEval(new Intl.DateTimeFormat("en-GB", { dateStyle: "medium", timeZone: "UTC" })
            .formatRange(d, Date.UTC(2024, 0, 7, 12)), "5\u2009–\u20097 Jan 2024");
        checkEval(new Date(d).toLocaleDateString("en-GB", { day: "numeric", month: "numeric", timeZone: "UTC" }), "05/01");
        checkEval(new Date(d).toLocaleDateString("en-GB", { year: "numeric", month: "numeric", timeZone: "UTC" }), "01/2024");
        checkEval(new Intl.DateTimeFormat("es-MX", { dateStyle: "short", timeZone: "UTC" }).format(d), "05/01/24");
        checkEval(new Intl.DateTimeFormat("es-MX", { dateStyle: "short", timeZone: "UTC" })
            .formatRange(d, Date.UTC(2024, 0, 7, 12)), "5/1/24\u2009–\u20097/1/24");
        checkEval(new Intl.DateTimeFormat("es-MX", { dateStyle: "short", timeZone: "UTC" })
            .formatRange(d, Date.UTC(2024, 0, 5, 18)), "05/01/24");
        checkEval(new Intl.DateTimeFormat("fr-BE", { dateStyle: "short", timeZone: "UTC" }).format(d), "5/01/24");
        checkEval(new Intl.DateTimeFormat("fr-BE", { dateStyle: "short", timeZone: "UTC" })
            .format(Date.UTC(2024, 10, 25, 20, 30)), "25/11/24");
        checkEval(new Intl.DateTimeFormat("fr-FR", { weekday: "long", timeZone: "UTC" }).format(d), "vendredi");
        checkEval(new Intl.DateTimeFormat("es-ES", { weekday: "long", timeZone: "UTC" }).format(d), "viernes");
        const same = (loc) => new Intl.DateTimeFormat(loc, { dateStyle: "short", timeStyle: "medium", timeZone: "UTC" });
        const nine = Date.UTC(2024, 0, 5, 9, 0), half5 = Date.UTC(2024, 0, 5, 17, 30);
        checkEval(same("de-DE").formatRange(nine, half5), "5.1.24, 09:00:00\u2009\u2013\u200917:30:00");
        checkEval(same("de-AT").formatRange(nine, half5), "5.1.24, 09:00:00\u2009\u2013\u200917:30:00");
        checkEval(same("fr-BE").formatRange(nine, half5), "5/1/24, 09:00:00\u2009\u2013\u200917:30:00");
        const noon = Date.UTC(2024, 0, 5, 12, 0), noon20 = Date.UTC(2024, 0, 20, 12, 0);
        const long = new Intl.DateTimeFormat("de-DE", { dateStyle: "short", timeStyle: "long", timeZone: "UTC" });
        checkEval(long.formatRange(noon, noon20), "05.01.24, 12:00:00 UTC\u2009\u2013\u200920.01.24, 12:00:00 UTC");
        checkEval(new Intl.DateTimeFormat("en-Latn-GB", { dateStyle: "short", timeZone: "UTC" }).format(d), "1/5/24");
        checkEval(new Intl.DateTimeFormat("en-GB", { era: "short", year: "numeric", month: "numeric", day: "numeric", timeZone: "UTC" })
            .formatRange(Date.UTC(2024, 0, 5, 12), Date.UTC(2024, 0, 5, 15)), "05/01/2024 AD");
        'passed'
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(value) => assert_eq!(value, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
