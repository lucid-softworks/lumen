//! Arabic DurationFormat and NumberFormat use CLDR plural forms, including dual and
//! placeholder-less unit patterns.
#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

fn run_all_tiers(source: &str) {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(value) => assert_eq!(value, "ok", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}

#[test]
fn arabic_duration_unit_plurals() {
    let source = r#"
        function same(actual, expected) {
            if (actual !== expected) throw Error('expected ' + expected + ', got ' + actual);
        }
        const longDf = new Intl.DurationFormat('ar', {style: 'long'});
        same(longDf.format({years: 1, months: 2}), 'سنة وشهران');
        same(
            JSON.stringify(longDf.formatToParts({years: 1, months: 2})),
            JSON.stringify([
                {type: 'unit', value: 'سنة', unit: 'year'},
                {type: 'literal', value: ' و'},
                {type: 'unit', value: 'شهران', unit: 'month'},
            ])
        );
        same(longDf.format({years: -1, months: -2}), 'سنة وشهران');
        same(longDf.format({years: 2}), 'سنتان');
        same(longDf.format({months: 3}), '3 أشهر');
        same(new Intl.DurationFormat('ar-u-nu-arab', {style: 'long'}).format({months: 3}), '٣ أشهر');
        same(longDf.format({weeks: 2}), 'أسبوعان');
        same(longDf.format({days: 11}), '11 يومًا');
        same(longDf.format({hours: 2}), 'ساعتان');
        same(longDf.format({minutes: 1}), 'دقيقة');
        same(longDf.format({seconds: 2}), 'ثانيتان');

        const shortDf = new Intl.DurationFormat('ar', {style: 'short'});
        same(shortDf.format({years: 1, months: 2}), 'سنة واحدة وشهران');
        same(
            JSON.stringify(shortDf.formatToParts({years: 1, months: 2})),
            JSON.stringify([
                {type: 'unit', value: 'سنة واحدة', unit: 'year'},
                {type: 'literal', value: ' و'},
                {type: 'unit', value: 'شهران', unit: 'month'},
            ])
        );

        const narrowLatn = new Intl.DurationFormat('ar-u-nu-latn', {style: 'narrow'});
        same(narrowLatn.format({years: 1, months: 2}), '1 سنة وشهران');

        const nf = new Intl.NumberFormat('ar', {style: 'unit', unit: 'month', unitDisplay: 'long'});
        same(nf.format(2), 'شهران');
        same(JSON.stringify(nf.formatToParts(2)), JSON.stringify([{type: 'unit', value: 'شهران'}]));
        same(nf.format(1.5), '1.5 شهر');
        const arab = new Intl.NumberFormat('ar-u-nu-arab', {style: 'unit', unit: 'month', unitDisplay: 'long'});
        same(arab.format(1.5), '١٫٥ شهر');
        'ok'
    "#;
    run_all_tiers(source);
}
