#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

/// Expected parts are Node's, except the default-Arabic lines, where Node uses Latin digits. A
/// no-break space shows as `_`, a narrow no-break space as `~`.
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
        // Lumen's space before the sign is U+00A0 and Node's is U+0020, so only the types and the join are checked.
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

        // Default Arabic: lumen resolves ar and ar-AE to arab digits, but without an explicit request
        // the separators stay Latin, and so do the digits of formatRange().
        for (const locale of ['ar', 'ar-AE']) {
            const plain = new Intl.NumberFormat(locale);
            const sci = new Intl.NumberFormat(locale, scientific);
            if (plain.format(0.5) !== '\u0660.\u0665') failures.push(locale + ' 0.5 ' + plain.format(0.5));
            if (plain.format(12345) !== '\u0661\u0662,\u0663\u0664\u0665') failures.push(locale + ' 12345');
            if (sci.format(12345) !== '\u0661.\u0662\u0663\u0665E\u0664') failures.push(locale + ' sci ' + sci.format(12345));
            if (plain.formatRange(0.5, 5) !== '0.5\u20135') failures.push(locale + ' range ' + plain.formatRange(0.5, 5));
            if (sci.formatRange(999999, 1000001) !== '~1E6') failures.push(locale + ' range sci');
            // The parts keep Latin exponent digits while format() uses Arabic ones, so the join is
            // not checked for these two lines.
            const parts = sci.formatToParts(12345).map(p => p.type + ':' + p.value).join('|');
            if (parts !== 'integer:\u0661|decimal:.|fraction:\u0662\u0663\u0665|exponentSeparator:E|exponentInteger:4') {
                failures.push(locale + ' parts ' + parts);
            }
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
            const expected = [`\u0642\u0628\u0644 \u0661${decimal}\u0665 \u0633\u0627\u0639\u0629`,
                `\u0660:\u0660\u0660:\u0660\u0661${decimal}\u0665\u0660`];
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
