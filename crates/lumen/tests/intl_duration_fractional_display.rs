#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn fractional_units_are_folded_and_cannot_be_displayed_independently() {
    let source = r#"
        function check(condition, message) {
            if (!condition) throw Error(message);
        }
        function mustReject(options, unit) {
            try { new Intl.DurationFormat('en', options); }
            catch (e) {
                if (e instanceof RangeError) return;
                throw e;
            }
            throw Error(unit + ': accepted always for fractional style');
        }
        for (const [parent, unit] of [['seconds', 'milliseconds'],
                                       ['milliseconds', 'microseconds'],
                                       ['microseconds', 'nanoseconds']]) {
            const display = unit + 'Display';
            for (const options of [{[unit]: 'numeric'}, {style: 'digital'}, {[parent]: 'numeric'}]) {
                const resolved = new Intl.DurationFormat('en', options).resolvedOptions();
                check(resolved[unit] === 'numeric' && resolved[display] === 'auto', unit);
                options[display] = 'always';
                mustReject(options, unit);
            }

            const fmt = new Intl.DurationFormat('en', {[unit]: 'numeric', [display]: 'auto'});
            const parts = fmt.formatToParts({[parent]: 1, [unit]: 250});
            check(parts.some(p => p.type === 'fraction' && p.value === '25' &&
                                  p.unit === parent.slice(0, -1)), 'fold ' + unit);

            const text = new Intl.DurationFormat('en', {[unit]: 'long', [display]: 'always'});
            check(text.resolvedOptions()[display] === 'always', 'text ' + unit);
        }
        const clock = new Intl.DurationFormat('en', {seconds: 'numeric', secondsDisplay: 'always'});
        check(clock.resolvedOptions().secondsDisplay === 'always', 'whole seconds');
        'ok'
    "#;

    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(v) => assert_eq!(v, "ok", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
