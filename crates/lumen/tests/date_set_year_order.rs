use lumen::{bytecode::Tier, Completion, Engine};

fn assert_tiers(source: &str, expected: &str) {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).expect("parse Date regression") {
            Completion::Value(actual) => assert_eq!(actual, expected, "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?} threw {name}: {message}"),
        }
    }
}

#[test]
fn date_set_year_uses_original_time() {
    assert_tiers(
        r#"
            function check(start, replacement, expected) {
                const d = new Date(start);
                let calls = 0;
                const result = d.setYear({ valueOf() {
                    calls++;
                    d.setTime(replacement);
                    return 4.9;
                } });
                return calls === 1 && result === expected && d.getTime() === expected;
            }
            const start = new Date(1968, 1, 29, 23, 45, 6, 7).getTime();
            const leap = new Date(1904, 1, 29, 23, 45, 6, 7).getTime();
            const jan1 = new Date(1904, 0, 1).getTime();
            [check(start, 0, leap), check(start, NaN, leap), check(NaN, start, jan1)].join(',')
        "#,
        "true,true,true",
    );
}

#[test]
fn date_set_year_checks_receiver_and_propagates_coercion_errors() {
    assert_tiers(
        r#"
            let calls = 0;
            const d = new Date(0);
            const sentinel = {};
            const year = { valueOf() { calls++; d.setTime(42); throw sentinel; } };
            let rejected = false, propagated = false;
            try { Date.prototype.setYear.call({}, year); } catch (e) { rejected = e instanceof TypeError; }
            try { d.setYear(year); } catch (e) { propagated = e === sentinel; }
            [rejected, propagated, calls, d.getTime()].join(',')
        "#,
        "true,true,1,42",
    );
}

#[test]
fn date_set_year_legacy_mapping_and_clipping() {
    assert_tiers(
        r#"
            const d = new Date(0);
            const years = [-0.5, 99.9, 100, -1];
            const mapped = [1900, 1999, 100, -1];
            for (let i = 0; i < years.length; ++i) {
                const year = years[i];
                const time = d.setYear(year);
                if (time !== d.getTime() || d.getFullYear() !== mapped[i]) throw Error('year ' + year);
            }
            for (const year of [NaN, Infinity, -Infinity, 275761]) {
                d.setTime(0);
                if (!Number.isNaN(d.setYear(year)) || !Number.isNaN(d.getTime())) throw Error('clip ' + year);
            }
            'ok'
        "#,
        "ok",
    );
}
