#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

fn assert_all_tiers(source: &str) {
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

#[test]
fn locale_hour_cycles_follow_language_and_region_preferences() {
    assert_all_tiers(
        r#"
        function check(tag, expected, options) {
            const actual = new Intl.Locale(tag, options).getHourCycles().join(',');
            if (actual !== expected) throw new Error(tag + ': ' + actual + ' != ' + expected);
        }
        const twelve = 'h12,h23';
        const twentyFour = 'h23,h12';
        check('en-US', twelve);
        check('en-GB', twentyFour);
        check('en', twelve);
        check('eo', twentyFour);
        check('fr-CA', twentyFour);
        check('en-CA', twelve);
        check('fr-US-u-rg-cazzzz', twentyFour);
        check('fr-u-sd-cabc', twentyFour);
        check('en-US-u-sd-gbeng', twelve);
        check('en-u-sd-gbeng', twentyFour);
        check('en-US-u-rg-gbzzzz-sd-cabc', twentyFour);
        check('en-US-u-rg-zzzzzz', twelve);
        check('en-US-u-rg-gb12345', twelve);
        check('en-GB-u-rg-419zzzz', twelve);
        check('en-US-u-rg-aqzzzz', twentyFour);
        check('en-XX', 'h23');
        check('ja-JP', 'h23,h11,h12');
        check('ru-RU', 'h23');
        check('en-US-u-hc-h24-rg-gbzzzz', 'h24');
        check('en-US-u-hc-h24', 'h11', {hourCycle: 'h11'});
        const locale = new Intl.Locale('en-US');
        locale.getHourCycles().push('h24');
        if (locale.getHourCycles().join(',') !== twelve) throw new Error('shared result');
        'passed';
    "#,
    );
}

#[test]
fn locale_week_info_follows_regional_data_and_first_day_overrides() {
    assert_all_tiers(
        r#"
        function check(tag, day, weekend, options) {
            const info = new Intl.Locale(tag, options).getWeekInfo();
            if (info.firstDay !== day || info.weekend.join(',') !== weekend) {
                throw new Error(tag + ': ' + JSON.stringify(info));
            }
        }
        check('en-US', 7, '6,7');
        check('en-GB', 1, '6,7');
        check('th', 7, '6,7');
        check('fa-IR', 6, '5');
        check('en-AF', 6, '4,5');
        check('ar-SA', 7, '5,6');
        check('en-IN', 7, '7');
        check('en-UG', 1, '7');
        check('dv-MV', 5, '6,7');
        check('en-u-sd-inka', 7, '7');
        check('en-US-u-sd-inka', 7, '6,7');
        check('en-US-u-rg-irzzzz-sd-inka', 6, '5');
        check('en-US-u-rg-zzzzzz', 7, '6,7');
        check('en-US-u-rg-ir12345', 7, '6,7');
        check('en-US-u-rg-230zzzz', 7, '6,7');
        check('en-US-u-rg-419zzzz', 1, '6,7');
        check('en-US-u-ca-iso8601', 1, '6,7');
        check('en-US-u-ca-iso8601-rg-afzzzz', 6, '4,5');
        check('en-US-u-ca-iso8601-fw-tue-rg-afzzzz', 2, '4,5');
        check('en-US-u-fw-foo', 7, '6,7');
        check('en-US-u-fw-mon-rg-afzzzz', 3, '4,5', {firstDayOfWeek: 3});
        check('eo', 1, '6,7');
        check('en-XX', 1, '6,7');
        const locale = new Intl.Locale('en-US');
        const info = locale.getWeekInfo();
        info.firstDay = 3;
        info.weekend.push(1);
        check('en-US', 7, '6,7');
        if (locale.getWeekInfo().firstDay !== 7 ||
            locale.getWeekInfo().weekend.join(',') !== '6,7') throw new Error('shared result');
        'passed';
    "#,
    );
}
