#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

fn run(source: &str) {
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

/// Expected strings are Node 26 output (ICU 78.3, CLDR 48). A no-break space shows as `_`.
#[test]
fn format_range_shares_affixes_like_icu() {
    run(r#"
        const usd = { style: "currency", currency: "USD" };
        const eur = { style: "currency", currency: "EUR" };
        const accounting = { ...usd, currencySign: "accounting" };
        const name = { ...usd, currencyDisplay: "name" };
        const percent = { style: "percent" };
        const compact = { notation: "compact" };
        const km = { style: "unit", unit: "kilometer" };
        const always = { signDisplay: "always" };
        const failures = [];
        for (const [locale, options, start, end, expected] of [
            // Accounting parentheses close, and are shared by two negatives.
            ["pt-BR", accounting, -5, -2, "-US$_5,00–2,00"],
            ["en", accounting, -5, -2, "($5.00–2.00)"],
            ["ja", accounting, -5, -2, "($5.00～2.00)"],
            ["en", accounting, -5, 2, "($5.00) – $2.00"],
            ["en", accounting, 5, -2, "$5.00 – ($2.00)"],
            // Equal affixes are shared unless they are a single character.
            ["en", usd, 2, 5, "$2.00 – $5.00"],
            ["en", usd, -5, -2, "-$5.00–2.00"],
            ["en", usd, -5, 2, "-$5.00 – $2.00"],
            ["en", { ...usd, ...always }, 5, -2, "+$5.00 – -$2.00"],
            ["en", { ...usd, ...always }, 1, Infinity, "+$1.00–∞"],
            ["pt-PT", eur, -Infinity, -2, "-∞ - 2,00_€"],
            ["de", eur, 2, 5, "2,00–5,00_€"],
            ["en", percent, 2, 5, "200% – 500%"],
            ["en", percent, -5, -2, "-500–200%"],
            ["de", percent, 2, 5, "200–500_%"],
            // The separator is spaced when the start keeps an affix.
            ["en", {}, 2, 5, "2–5"],
            ["en", {}, -5, 2, "-5 – 2"],
            ["en", {}, -5, -2, "-5 – -2"],
            ["en", {}, 5, -2, "5–-2"],
            ["en", { notation: "scientific" }, 2, 5, "2E0 – 5E0"],
            ["en", compact, 1000, 2000, "1K – 2K"],
            ["en", { ...compact, compactDisplay: "long" }, 1000, 2000, "1–2 thousand"],
            ["en", { ...percent, ...compact }, 2, 5, "200–500%"],
            // The separator of each locale.
            ["pt-BR", {}, 2, 5, "2–5"],
            ["pt-PT", {}, 2, 5, "2 - 5"],
            ["es", {}, 2, 5, "2-5"],
            ["zh", {}, 2, 5, "2-5"],
            ["ja", {}, 2, 5, "2～5"],
            ["ja", {}, -5, 2, "-5 ～ 2"],
            ["ko", {}, 2, 5, "2~5"],
            // A unit or currency name is shared, in the plural form of the range.
            ["en", name, 2, 5, "2.00–5.00 US dollars"],
            ["en", name, -5, 2, "-5.00 – 2.00 US dollars"],
            ["en", { ...name, maximumFractionDigits: 0 }, 0, 1, "0–1 US dollars"],
            ["en", km, 2, 5, "2–5 km"],
            ["en", km, -5, -2, "-5 – -2 km"],
            ["en", { ...km, ...compact }, 1000, 3e6, "1K – 3M km"],
            ["en", { ...km, unitDisplay: "long" }, 0, 1, "0–1 kilometers"],
            ["es", { ...km, unitDisplay: "long" }, 0, 1, "0-1 kilómetros"],
            ["pl", { ...km, unitDisplay: "long" }, 1, 2, "1–2 kilometry"],
            ["en", { style: "unit", unit: "percent" }, 2, 5, "2% – 5%"],
            // A language without unit data still keeps both compact words.
            ["sl", { ...km, ...compact }, 1000, 3e6, "1_tis. – 3_mio. km"],
            // Equal results are approximate; the sign goes where a sign would.
            ["en", usd, 5, 5, "~$5.00"],
            ["en", {}, -5, -5, "~-5"],
            ["en", accounting, -5, -5, "($5.00)"],
            ["ru", {}, 5, 5, "≈5"],
            ["fr", {}, 5, 5, "≃5"],
            ["fr-CA", {}, 5, 5, "≈5"],
            ["ja-u-nu-arab", {}, 5, 5, "~٥"],
        ]) {
            const f = new Intl.NumberFormat(locale, options);
            const text = f.formatRange(start, end).replaceAll("\u00a0", "_");
            const parts = f.formatRangeToParts(start, end).map(p => p.value).join("")
                .replaceAll("\u00a0", "_");
            if (text !== expected || parts !== expected)
                failures.push(`${locale} ${start} ${end}: ${text}, ${parts} should be ${expected}`);
        }
        failures.join("\n") || "passed"
    "#);
}

#[test]
fn format_range_to_parts_marks_shared_affixes() {
    run(r#"
        const usd = { style: "currency", currency: "USD" };
        const failures = [];
        for (const [options, start, end, expected] of [
            [{ ...usd, currencySign: "accounting", maximumFractionDigits: 0 }, -5, -2,
                "literal:(:shared|currency:$:shared|integer:5:startRange|literal:–:shared|" +
                "integer:2:endRange|literal:):shared"],
            [{ ...usd, maximumFractionDigits: 0 }, 2, 5,
                "currency:$:startRange|integer:2:startRange|literal: – :shared|" +
                "currency:$:endRange|integer:5:endRange"],
            [{ ...usd, currencyDisplay: "name", maximumFractionDigits: 0 }, -5, 2,
                "minusSign:-:startRange|integer:5:startRange|literal: – :shared|" +
                "integer:2:endRange|literal: :shared|currency:US dollars:shared"],
            [{ style: "unit", unit: "kilometer" }, 2, 5,
                "integer:2:startRange|literal:–:shared|integer:5:endRange|" +
                "literal: :shared|unit:km:shared"],
            [{}, -5, -5, "approximatelySign:~:shared|minusSign:-:shared|integer:5:shared"],
        ]) {
            const got = new Intl.NumberFormat("en", options).formatRangeToParts(start, end)
                .map(p => [p.type, p.value, p.source].join(":")).join("|");
            if (got !== expected) failures.push(got + " should be " + expected);
        }
        failures.join("\n") || "passed"
    "#);
}

#[test]
fn select_range_follows_cldr_plural_ranges() {
    run(r#"
        const failures = [];
        for (const [locale, start, end, expected] of [
            ["de", -1, 1, "other"],
            ["es", 0, 1, "other"],
            ["fr", -5, 1, "other"],
            ["fr", 0, 1, "one"],
            ["pl", -2, 1, "other"],
            ["sl", 0, 1, "few"],
            ["ar", 0, 1, "zero"],
            ["ar", 1, 2, "other"],
        ]) {
            const got = new Intl.PluralRules(locale).selectRange(start, end);
            if (got !== expected) failures.push(`${locale} ${start} ${end}: ${got}`);
        }
        failures.join("\n") || "passed"
    "#);
}
