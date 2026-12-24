use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn padding_past_the_longest_string_throws() {
    let source = r#"
        function name(pad) {
            try { pad(); } catch (error) { return error.name; }
            return 'none';
        }
        for (const length of [2 ** 40, 2 ** 53, Infinity]) {
            for (const method of ['padStart', 'padEnd']) {
                const found = name(() => 'a'[method](length, 'xy'));
                if (found !== 'RangeError') throw new Error(`${method} ${length}: ${found}`);
                // An empty filler returns the string, whatever the length.
                if ('a'[method](length, '') !== 'a') throw new Error(`${method} ${length}: filler`);
            }
        }
        // The limit counts encoded bytes, and this filler takes two for each unit.
        const wide = name(() => ''.padEnd(2 ** 25 + 1, '\u00e9'));
        if (wide !== 'RangeError') throw new Error(`two bytes: ${wide}`);
        // Halves of a pair that join across copies take less than the copies do on their own.
        const joined = ''.padEnd(2 ** 24 + 2, '\udc00\ud800').length;
        if (joined !== 2 ** 24 + 2) throw new Error(`joined halves: ${joined}`);
        if ('a'.padStart(5, 'xy') + 'a'.padEnd(5, 'xy') !== 'xyxyaaxyxy') throw new Error('short');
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
