#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn locale_calendar_preferences_follow_the_region() {
    let source = r#"
        function check(tag, expected) {
            const actual = new Intl.Locale(tag).getCalendars().join(',');
            if (actual !== expected) throw new Error(tag + ': ' + actual + ' != ' + expected);
        }
        const thai = 'buddhist,gregory';
        const japan = 'gregory,japanese';
        check('th', thai);
        check('und-Thai', thai);
        check('th-JP-u-sd-inka', japan);
        check('en-u-sd-inka', 'gregory,indian');
        check('en-JP-u-rg-thzzzz-sd-inka', thai);
        check('en-TH-u-rg-gbzzzz', 'gregory');
        check('en-TH-u-rg-zzzzzz', thai);
        check('en-TH-u-rg-jp12345', thai);
        check('en-TH-u-rg-jp13-extra', thai);
        check('en-TH-u-rg-230zzzz', 'gregory,ethiopic');
        check('abcdefgh', 'gregory');
        check('zh-TW', 'gregory,roc,chinese');
        check('en-JP-u-ca-buddhist-rg-thzzzz', 'buddhist');
        check('en-JP-u-ca-bangla', 'bangla');
        const locale = new Intl.Locale('en-TH', {calendar: 'iso8601'});
        locale.getCalendars().push('gregory');
        if (locale.getCalendars().join(',') !== 'iso8601') throw new Error('shared result');
        'passed';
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
