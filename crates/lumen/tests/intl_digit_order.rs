#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn intl_delays_digit_conversion_until_after_rounding_options() {
    let source = r#"
        for (const Constructor of [Intl.NumberFormat, Intl.PluralRules]) {
            const sentinel = new Error("read");
            for (const digits of [
                { roundingIncrement: 5, maximumSignificantDigits: 2 },
                { roundingIncrement: 5, minimumFractionDigits: 0, maximumFractionDigits: 2 },
                { minimumFractionDigits: 5, maximumFractionDigits: 2 },
                { minimumSignificantDigits: 5, maximumSignificantDigits: 2 },
                { maximumFractionDigits: 101 },
                { maximumSignificantDigits: 22 },
            ]) {
                let caught;
                try {
                    new Constructor("en", { ...digits, get trailingZeroDisplay() { throw sentinel; } });
                } catch (e) { caught = e; }
                if (caught !== sentinel) throw Error("wrong error priority");
            }
            const log = [];
            const digit = name => ({ valueOf() { log.push(name); return 2; } });
            new Constructor("en", {
                get minimumFractionDigits() { log.push("read"); return digit("fraction"); },
                maximumSignificantDigits: digit("significant"),
                roundingPriority: "morePrecision",
                get trailingZeroDisplay() { log.push("trailing"); return "auto"; }
            });
            if (log.join() !== "read,trailing,significant,fraction") throw Error(log.join());
            new Constructor("en", {
                maximumSignificantDigits: 3,
                minimumFractionDigits: { valueOf() { throw Error("unused fraction"); } }
            });
            for (const options of [
                { minimumIntegerDigits: 0, get minimumFractionDigits() { throw sentinel; } },
                { maximumFractionDigits: 100.5 },
                { maximumSignificantDigits: 22 },
            ]) {
                let caught;
                try { new Constructor("en", options); } catch (e) { caught = e; }
                if (!(caught instanceof RangeError)) throw Error("missing range check");
            }
        }
        "passed"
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
