#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

// The direction comes from the script in the tag, or the likely script when the tag has none.
#[test]
fn locale_text_direction_follows_the_script() {
    let source = r#"
        const expected = {
            en: 'ltr', und: 'ltr', ar: 'rtl', he: 'rtl', fa: 'rtl', dv: 'rtl',
            'und-Arab': 'rtl', 'en-Arab': 'rtl', 'ar-Latn': 'ltr', 'en-Hebr': 'rtl',
            pa: 'ltr', 'pa-PK': 'rtl', 'ar-u-nu-latn': 'rtl',
            abcdefgh: undefined, 'abcdefgh-Latn': 'ltr', 'abcdefgh-Arab': 'rtl', qfz: undefined,
            'ar-Zyyy': undefined, 'en-Zinh': undefined, 'und-Zzzz': undefined, 'en-Brai': undefined,
            'ar-Aaaa': undefined, 'en-Qaaq': undefined,
        };
        for (const tag in expected) {
            const info = new Intl.Locale(tag).getTextInfo();
            if (info.direction !== expected[tag] || !('direction' in info)) {
                throw new Error(tag + ': got ' + info.direction + ', expected ' + expected[tag]);
            }
        }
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
