//! Numeric sub-second options have fractional style and cannot be displayed independently.
#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn duration_format_rejects_always_display_for_fractional_units() {
    let source = r#"
        function same(actual, expected) {
            if (actual !== expected) throw Error('expected ' + expected + ', got ' + actual);
        }
        function rejects(options) {
            let caught;
            try { new Intl.DurationFormat('en', options); }
            catch (e) { caught = e; }
            same(caught instanceof RangeError, true);
        }

        // Each explicitly numeric sub-second unit is fractional.
        for (const unit of ['milliseconds', 'microseconds', 'nanoseconds']) {
            rejects({[unit]: 'numeric', [unit + 'Display']: 'always'});
            const numeric = new Intl.DurationFormat('en', {
                [unit]: 'numeric', [unit + 'Display']: 'auto'
            }).resolvedOptions();
            same(numeric[unit], 'numeric');
            same(numeric[unit + 'Display'], 'auto');

            const named = new Intl.DurationFormat('en', {
                [unit]: 'long', [unit + 'Display']: 'always'
            }).resolvedOptions();
            same(named[unit], 'long');
            same(named[unit + 'Display'], 'always');
        }

        // Style resolution can also make a sub-second unit fractional implicitly.
        rejects({style: 'digital', millisecondsDisplay: 'always'});
        rejects({seconds: 'numeric', millisecondsDisplay: 'always'});
        rejects({milliseconds: 'numeric', microsecondsDisplay: 'always'});
        rejects({microseconds: 'numeric', nanosecondsDisplay: 'always'});

        // A numeric whole-second unit may still use display:always.
        const seconds = new Intl.DurationFormat('en', {
            seconds: 'numeric', secondsDisplay: 'always'
        }).resolvedOptions();
        same(seconds.seconds, 'numeric');
        same(seconds.secondsDisplay, 'always');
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
