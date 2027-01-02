//! A month name and a year without a day take a space, not the comma that follows a day.
#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn month_name_and_year_without_a_day_have_no_comma() {
    // Expected strings are the output of Node.js 26.15.1.
    let source = r#"
        const same = (actual, expected) => {
            if (actual !== expected) throw new Error(`got ${actual}, expected ${expected}`);
        };
        const start = Date.UTC(2022, 2, 5, 15, 4);
        const format = (options, locale = "en-US") =>
            new Intl.DateTimeFormat(locale, {timeZone: "UTC", ...options});

        same(format({year: "numeric", month: "long"}).format(start), "March 2022");
        same(format({year: "numeric", month: "short"}).format(start), "Mar 2022");
        same(format({year: "numeric", month: "narrow"}).format(start), "M 2022");
        same(format({year: "2-digit", month: "short"}).format(start), "Mar 22");
        same(format({era: "short", year: "numeric", month: "long"}).format(start), "March 2022 AD");
        same(format({year: "numeric", month: "short", hour: "numeric"}).format(start),
            "Mar 2022, 3 PM");
        same(new Date(start).toLocaleDateString("en-US",
            {year: "numeric", month: "long", timeZone: "UTC"}), "March 2022");

        const fmt = format({year: "numeric", month: "long"});
        same(fmt.formatToParts(start).map(p => `${p.type}=${p.value}`).join("|"),
            "month=March|literal= |year=2022");
        same(fmt.formatRange(start, Date.UTC(2022, 5, 5)), "March\u2009–\u2009June 2022");
        same(fmt.formatRange(start, Date.UTC(2023, 1, 5)), "March 2022\u2009–\u2009February 2023");

        same(format({year: "numeric", month: "long"}, "en-GB").format(start), "March 2022");
        same(format({year: "numeric", month: "long"}, "fr").format(start), "mars 2022");
        same(format({year: "numeric", month: "long"}, "de").format(start), "März 2022");
        same(format({year: "numeric", month: "long"}, "it").format(start), "marzo 2022");
        same(format({year: "numeric", month: "long"}, "nl").format(start), "maart 2022");

        // The comma after a day stays, and so do the ones that CLDR has without a day.
        same(format({year: "numeric", month: "long", day: "numeric"}).format(start),
            "March 5, 2022");
        same(format({year: "numeric", month: "short"}, "ku").format(0), "rbn, 1970");
        same(format({year: "numeric", month: "narrow"}, "ku").format(0), "R, 1970");
        same(format({era: "short", year: "numeric", month: "long"}, "en-IN-u-ca-buddhist")
            .format(start), "March, 2565 BE");
        // Indian English has it only in some calendars, and not when the tag names a script.
        same(format({year: "numeric", month: "long"}, "en-IN").format(start), "March 2022");
        same(format({era: "short", year: "numeric", month: "long"}, "en-IN-u-ca-japanese")
            .format(start), "March 4 Reiwa");
        same(format({era: "short", year: "numeric", month: "long"}, "en-Latn-IN-u-ca-buddhist")
            .format(start), "March 2565 BE");
        same(format({era: "short", year: "numeric", month: "long"}, "en-US-u-ca-buddhist")
            .format(start), "March 2565 BE");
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
