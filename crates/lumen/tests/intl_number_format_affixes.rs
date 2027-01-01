#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

/// A no-break space shows as `_`, a narrow no-break space as `~`.
#[test]
fn format_to_parts_labels_percent_unit_and_arabic_symbols() {
    let source = r#"
        const failures = [];
        const check = (locale, options, value, expected) => {
            const f = new Intl.NumberFormat(locale, options);
            const parts = f.formatToParts(value);
            const got = parts.map(p => p.type + ':' + p.value).join('|')
                .replaceAll('\u00a0', '_').replaceAll('\u202f', '~');
            if (got !== expected) failures.push(got + ' should be ' + expected);
            if (parts.map(p => p.value).join('') !== f.format(value)) failures.push('text ' + got);
        };
        const percent = { style: 'percent' };
        const compact = { notation: 'compact' };
        const compactPercent = { ...percent, ...compact };
        const scientific = { notation: 'scientific' };

        // A space before the percent sign is a literal; the sign is a percentSign part.
        check('de', percent, 5, 'integer:500|literal:_|percentSign:%');
        check('en', percent, 5, 'integer:500|percentSign:%');
        check('de', { ...percent, signDisplay: 'always' }, 5, 'plusSign:+|integer:500|literal:_|percentSign:%');

        // Compact percent types the sign as a unit, as Node does, and the words as compact parts.
        check('en', compactPercent, 5, 'integer:500|unit:%');
        check('en', compactPercent, 12345, 'integer:1|decimal:.|fraction:2|compact:M|unit:%');
        // The German compact percent uses a regular space before the sign.
        const deCompact = new Intl.NumberFormat('de', compactPercent);
        const deParts = deCompact.formatToParts(12345);
        const deTypes = deParts.map(p => p.type).join();
        if (deTypes !== 'integer,decimal,fraction,literal,compact,literal,unit') failures.push('de ' + deTypes);
        if (deParts.map(p => p.value).join('') !== deCompact.format(12345)) failures.push('de text');
        check('it', compactPercent, 1500000, 'integer:150|literal:_|compact:Mln|unit:%');

        // A unit pattern with a narrow no-break space separates the number from the unit.
        check('fr', { style: 'unit', unit: 'meter' }, 5, 'integer:5|literal:~|unit:m');
        check('fr', { style: 'unit', unit: 'meter' }, 12345, 'integer:12|group:~|integer:345|literal:~|unit:m');

        // Currency codes and symbols are unchanged.
        check('en', { style: 'currency', currency: 'EUR', notation: 'compact' }, 12345,
            'currency:€|integer:12|compact:K');

        // Default Arabic uses Latin digits throughout.
        for (const locale of ['ar', 'ar-AE']) {
            const plain = new Intl.NumberFormat(locale);
            const sci = new Intl.NumberFormat(locale, scientific);
            if (plain.format(0.5) !== '0.5') failures.push(locale + ' 0.5 ' + plain.format(0.5));
            if (plain.format(12345) !== '12,345') failures.push(locale + ' 12345');
            if (sci.format(12345) !== '1.235E4') failures.push(locale + ' sci ' + sci.format(12345));
            if (plain.formatRange(0.5, 5) !== '0.5\u20135') failures.push(locale + ' range ' + plain.formatRange(0.5, 5));
            if (sci.formatRange(999999, 1000001) !== '~1E6') failures.push(locale + ' range sci');
            check(locale, scientific, 12345, 'integer:1|decimal:.|fraction:235|exponentSeparator:E|exponentInteger:4');
        }

        // Swedish ×10^ contains digits that must round-trip through both parts APIs.
        const sv = new Intl.NumberFormat("sv-u-nu-arab", scientific);
        const join = parts => parts.map(p => p.value).join("");
        if (join(sv.formatToParts(-0.00012)) !== sv.format(-0.00012)) failures.push("sv exponent");
        if (join(sv.formatRangeToParts(12, 12000)) !== sv.formatRange(12, 12000)) failures.push("sv range");

        // Arabic numbering requested by the tag: decimal U+066B and exponent أس.
        check('ar-u-nu-arab', scientific, 12345,
            'integer:\u0661|decimal:\u066b|fraction:\u0662\u0663\u0665|exponentSeparator:\u0623\u0633|exponentInteger:\u0664');
        const arabText = new Intl.NumberFormat('ar-u-nu-arab', scientific).format(12345);
        if (arabText !== '\u0661\u066b\u0662\u0663\u0665\u0623\u0633\u0664') failures.push('format ' + arabText);
        // Arabic numbering requested by the numberingSystem option, as in Node.
        check('ar', { numberingSystem: 'arab', ...scientific }, 12345,
            'integer:\u0661|decimal:\u066b|fraction:\u0662\u0663\u0665|exponentSeparator:\u0623\u0633|exponentInteger:\u0664');
        if (new Intl.NumberFormat('ar', { numberingSystem: 'arab' }).format(0.5) !== '\u0660\u066b\u0665') {
            failures.push('option format');
        }
        // The option overrides the tag, and Latin digits keep the Latin separators.
        check('ar-u-nu-arab', { numberingSystem: 'latn', ...scientific }, 12345,
            'integer:1|decimal:.|fraction:235|exponentSeparator:E|exponentInteger:4');
        // The extended Arabic-Indic digits use the same decimal separator.
        const ext = new Intl.NumberFormat('ar-u-nu-arabext').formatToParts(0.5);
        if (ext.find(p => p.type === 'decimal').value !== '\u066b') failures.push('arabext decimal');
        // A requested numbering system prints its digits in ranges too, as in Node.
        const checkRange = (locale, options, a, b, expected) => {
            const got = new Intl.NumberFormat(locale, options).formatRange(a, b);
            if (got !== expected) failures.push(got + ' should be ' + expected);
        };
        const arabRange = '\u0660\u066b\u0665\u2013\u0665';
        checkRange('ar-u-nu-arab', {}, 0.5, 5, arabRange);
        checkRange('ar', { numberingSystem: 'arab' }, 0.5, 5, arabRange);
        checkRange('ar-u-nu-arabext', {}, 0.5, 5, '\u06f0\u066b\u06f5\u2013\u06f5');
        checkRange('ar-u-nu-arab', scientific, 999999, 1000001, '~\u0661\u0623\u0633\u0666');
        const rangeParts = new Intl.NumberFormat('ar-u-nu-arab').formatRangeToParts(0.5, 5)
            .map(p => p.type + ':' + p.value).join('|');
        const arabRangeParts = 'integer:\u0660|decimal:\u066b|fraction:\u0665|literal:\u2013|integer:\u0665';
        if (rangeParts !== arabRangeParts) failures.push('range parts ' + rangeParts);
        // An ignored numbering system is not a request: the output is the same as without it, as in Node.
        const outputs = (locale, options) => {
            const f = new Intl.NumberFormat(locale, options);
            const sci = new Intl.NumberFormat(locale, { ...options, ...scientific });
            const resolved = f.resolvedOptions();
            return JSON.stringify([resolved.locale, resolved.numberingSystem, f.format(0.5),
                sci.formatToParts(12345), f.formatRange(0.5, 5)]);
        };
        const same = (locale, options, plainLocale, plainOptions) => {
            const got = outputs(locale, options);
            const expected = outputs(plainLocale, plainOptions);
            if (got !== expected) failures.push(got + ' should be ' + expected);
        };
        const ignored = { numberingSystem: 'foobar' };
        const arab = { numberingSystem: 'arab' };
        same('ar', ignored, 'ar', {});
        same('ar-u-nu-foobar', {}, 'ar', {});
        same('ar-u-nu-foobar', ignored, 'ar', {});
        // A supported option still counts when the tag's value is ignored.
        same('ar-u-nu-foobar', arab, 'ar', arab);
        checkRange('ar-u-nu-foobar', arab, 0.5, 5, arabRange);
        // ECMA-402 keeps the tag's value when the option is ignored (Node drops both).
        same('ar-u-nu-arab', ignored, 'ar-u-nu-arab', {});

        // RelativeTimeFormat and DurationFormat do not turn their default into a request either.
        const relative = (locale, options) =>
            new Intl.RelativeTimeFormat(locale, options).format(-1.5, 'hour');
        const duration = (locale, options) =>
            new Intl.DurationFormat(locale, { ...options, style: 'digital', fractionalDigits: 2 })
                .format({ seconds: 1, milliseconds: 500 });
        for (const [locale, options, decimal] of [
            ['ar', {}, '.'], ['ar', ignored, '.'], ['ar-u-nu-foobar', {}, '.'],
            ['ar', arab, '\u066b'], ['ar-u-nu-arab', {}, '\u066b'], ['ar-u-nu-arab', ignored, '\u066b'],
        ]) {
            const outputs = [relative(locale, options), duration(locale, options)];
            const expected = decimal === '.' ? ['قبل 1.5 ساعة', '0:00:01.50'] : ['قبل ١٫٥ ساعة', '٠:٠٠:٠١٫٥٠'];
            outputs.forEach((got, k) => {
                if (got !== expected[k]) failures.push(got + ' should be ' + expected[k]);
            });
        }
        failures.join('\n') || 'passed'
    "#;

    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        match engine.eval(source, false).unwrap() {
            Completion::Value(value) => assert_eq!(value, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn range_preserves_distinct_endpoint_signs() {
    let source = r#"
        const usd = { style: "currency", currency: "USD" };
        const eur = { style: "currency", currency: "EUR" };
        const failures = [];
        for (const [locale, options, start, end, expected] of [
            ["en", usd, -5, 2, "-$5.00 – $2.00"],
            ["en", { ...usd, signDisplay: "always" }, 5, -2, "+$5.00 – -$2.00"],
            ["en", { ...usd, signDisplay: "always" }, -5, 2, "-$5.00 – +$2.00"],
            ["en", usd, -5, -2, "-$5.00–2.00"],
            ["en", { ...usd, signDisplay: "always" }, 1, Infinity, "+$1.00–∞"],
            ["pt-PT", eur, -Infinity, -2, "-∞ - 2,00\u00a0€"],
            ["pt-PT", eur, -5, 2, "-5,00\u00a0€ - 2,00\u00a0€"],
            ["pt-PT", { ...eur, signDisplay: "always" }, 5, -2, "+5,00\u00a0€ - -2,00\u00a0€"],
            ["pt-PT", eur, 2, 5, "2,00 - 5,00\u00a0€"],
            ["pt-PT", {}, -5, -2, "-5 - -2"],
        ]) {
            const f = new Intl.NumberFormat(locale, options);
            const text = f.formatRange(start, end);
            const parts = f.formatRangeToParts(start, end);
            if (text !== expected || parts.map(p => p.value).join("") !== expected)
                failures.push(text + " expected " + expected);
            if (start > 0 && end < 0 && !parts.some(p => p.type === "minusSign" && p.source === "endRange"))
                failures.push("missing endRange minusSign: " + text);
        }
        failures.join("\n") || "passed"
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        match engine.eval(source, false).unwrap() {
            Completion::Value(value) => assert_eq!(value, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn range_identity_preserves_hidden_signs() {
    let source = r#"
        const range = "startRange,shared,endRange";
        const shared = "shared,shared";
        function check(a, b, expected, sources, signDisplay = "never") {
            const f = new Intl.NumberFormat("en-US", { signDisplay, maximumFractionDigits: 0 });
            const text = f.formatRange(a, b);
            const parts = f.formatRangeToParts(a, b);
            const actual = parts.map(p => p.source).join();
            if (text !== expected || parts.map(p => p.value).join("") !== expected || actual !== sources)
                throw new Error(text + " " + actual + " expected " + expected + " " + sources);
        }
        check(-5, 5, "5–5", range);
        check(5, 5, "~5", shared);
        check(5, -5, "5–5", range);
        check(-5n, "5", "5–5", range);
        check(-5.1, 5.2, "5–5", range);
        check(-5.1, -5.2, "~5", shared);
        check(-0.1, 0.1, "0–0", range);
        check(-0.1, 0.1, "0–0", range, "exceptZero");
        check(-0, 0, "~0", shared);
        check("-0", "0", "~0", shared);
        check("-0", 0, "0–0", range);
        check("-0e0", "0", "~0", shared);
        check("\uFEFF-0e0", "0", "~0", shared);
        check(-0, "0e0", "0–0", range);
        check("-1e-400", 0, "~0", shared);
        check(-0, "0x0", "~0", shared);

        const compact = new Intl.NumberFormat("it", {
            signDisplay: "never", notation: "compact", compactDisplay: "long",
        });
        for (const [a, b, text, types, sources] of [
            [-1000, 1000, "mille", "compact", "shared"],
            [1001, -1001, "mille", "compact", "shared"],
            [1000, 1000, "~mille", "approximatelySign,compact", shared],
            [-2000, 2000, "2-2 mila", "integer,literal,integer,literal,compact", range + ",shared,shared"],
        ]) {
            const parts = compact.formatRangeToParts(a, b);
            if (compact.formatRange(a, b) !== text || parts.map(p => p.value).join("") !== text ||
                parts.map(p => p.type).join() !== types || parts.map(p => p.source).join() !== sources)
                throw new Error(JSON.stringify(parts));
        }
        "passed"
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
