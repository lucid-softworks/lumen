//! Collation option values are ASCII-case-insensitive before locale negotiation.
#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn collation_options_are_canonicalized_before_matching() {
    let source = r#"
        function same(actual, expected) {
            if (actual !== expected) throw Error('expected ' + expected + ', got ' + actual);
        }

        // Compare both the resolved option and actual phonebook sort order.
        for (const collation of ['phonebk', 'PHONEBK', 'PhOnEbK']) {
            const collator = new Intl.Collator('de', {collation});
            same(collator.resolvedOptions().collation, 'phonebk');
            same(['Af', 'Ä', 'Ab'].sort(collator.compare).join(','), 'Ab,Ä,Af');
        }

        // A supported explicit option overrides a different extension even in uppercase.
        const overridden = new Intl.Collator('de-u-co-emoji', {collation: 'PHONEBK'});
        same(overridden.resolvedOptions().collation, 'phonebk');
        same(['Af', 'Ä', 'Ab'].sort(overridden.compare).join(','), 'Ab,Ä,Af');

        // The same normalized value does not remove an equivalent Unicode extension.
        const equal = new Intl.Collator('de-u-co-phonebk', {collation: 'PHONEBK'});
        same(equal.resolvedOptions().locale, 'de-u-co-phonebk');

        // Other supported values are normalized as well; this is not a German-only rule.
        same(new Intl.Collator('zh', {collation: 'STROKE'}).resolvedOptions().collation, 'stroke');

        // Preserve fallback for unsupported values and restrictions for search usage.
        same(new Intl.Collator('en', {collation: 'PHONEBK'}).resolvedOptions().collation, 'default');
        same(new Intl.Collator('de', {collation: 'NOTREAL'}).resolvedOptions().collation, 'default');
        same(new Intl.Collator('de', {usage: 'search', collation: 'PHONEBK'}).resolvedOptions().collation, 'default');

        let conversions = 0;
        const coercible = {toString() { conversions++; return 'PHONEBK'; }};
        same(new Intl.Collator('de', {collation: coercible}).resolvedOptions().collation, 'phonebk');
        same(conversions, 1);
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
