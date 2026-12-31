use lumen::{bytecode::Tier, Completion, Engine};

// Every generic String.prototype method converts its receiver with ToString, so a String
// wrapper goes through @@toPrimitive, toString and valueOf like any other object. Only
// String.prototype.toString and valueOf read the wrapped string directly.
#[test]
fn string_methods_convert_wrapper_receivers_with_to_string() {
    let source = r#"
        function same(actual, expected, label) {
            if (actual !== expected) throw new Error(label + ': got ' + actual + ', expected ' + expected);
        }
        const methods = {
            at: [0], charAt: [0], charCodeAt: [0], codePointAt: [0], concat: ['z'], endsWith: ['n'],
            includes: ['w'], indexOf: ['w'], isWellFormed: [], lastIndexOf: ['w'], localeCompare: ['Own'],
            match: [/w/], normalize: [], padEnd: [5, '.'], padStart: [5, '.'], repeat: [2],
            replace: ['w', 'W'], replaceAll: ['w', 'W'], search: [/w/], slice: [1], split: ['w'],
            startsWith: ['O'], substr: [1], substring: [1], toLocaleLowerCase: [], toLocaleString: [],
            toLocaleUpperCase: [], toLowerCase: [], toUpperCase: [], toWellFormed: [], trim: [],
            trimEnd: [], trimStart: [], anchor: ['a'], big: [], link: ['u'],
        };
        function overridden() {
            const own = new String('unused');
            own.toString = () => 'Own';
            for (const name in methods) {
                same(JSON.stringify(own[name](...methods[name])),
                    JSON.stringify('Own'[name](...methods[name])), name);
            }
        }
        function primitiveHintAndOrder() {
            const events = [];
            const boxed = new String('unused');
            boxed[Symbol.toPrimitive] = hint => { events.push(hint); return 'xy'; };
            const count = { valueOf() { events.push('count'); return 2; } };
            same(boxed.repeat(count), 'xyxy', '@@toPrimitive');
            same(events.join(), 'string,count', 'conversion order');
            same(String.prototype.valueOf.call(boxed), 'unused', 'valueOf');
            same(String.prototype.toString.call(boxed), 'unused', 'toString');
        }
        function failures() {
            const sentinel = {};
            const throwing = new String('unused');
            throwing.toString = () => { throw sentinel; };
            let caught;
            try { throwing.trim(); } catch (error) { caught = error; }
            same(caught, sentinel, 'throwing toString');
            const symbol = new String('unused');
            symbol[Symbol.toPrimitive] = () => Symbol();
            caught = undefined;
            try { symbol.trim(); } catch (error) { caught = error.name; }
            same(caught, 'TypeError', 'symbol result');
        }
        function untouched() {
            same(new String('ab').repeat(2), 'abab', 'plain wrapper');
            class Derived extends String { toString() { return 'derived'; } }
            same(new Derived('base').slice(0, 3), 'der', 'subclass');
        }
        for (let i = 0; i < 3; i++) {
            overridden();
            primitiveHintAndOrder();
            failures();
            untouched();
        }
        'passed'
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        check(source, tier);
    }
}

// The conversion runs user code, which may write to the receiver it is converting.
#[test]
fn string_methods_allow_the_receiver_to_change_during_conversion() {
    let source = r#"
        function convert(receiver) {
            receiver.toString = function () { this.calls = (this.calls || 0) + 1; return 'a'; };
            const result = String.prototype.repeat.call(receiver, 3);
            return result + ':' + receiver.calls;
        }
        for (let i = 0; i < 3; i++) {
            for (const receiver of [{}, [], new String('unused')]) {
                const result = convert(receiver);
                if (result !== 'aaa:1') throw new Error('got ' + result);
            }
        }
        'passed'
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        check(source, tier);
    }
}

#[test]
fn repeat_truncates_count_before_range_check() {
    let source = r#"
        function checkRepeat() {
            if ('ab'.repeat(-0.5) !== '') throw new Error('negative fraction');
            if ('ab'.repeat('2.9') !== 'abab') throw new Error('positive fraction');
            if ('ab'.repeat(NaN) !== '') throw new Error('NaN');
            for (const count of [-1, -1.5, Infinity, -Infinity]) {
                try { 'ab'.repeat(count); }
                catch (error) {
                    if (error instanceof RangeError) continue;
                    throw error;
                }
                throw new Error('expected RangeError for ' + count);
            }
        }
        checkRepeat();
        'passed'
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        check(source, tier);
    }
}

#[test]
fn to_well_formed_preserves_pairs_next_to_lone_surrogates() {
    let source = r#"
        function check(input, expected) {
            const fixed = input.toWellFormed();
            if (fixed !== expected) throw new Error('wrong replacement: ' + JSON.stringify(fixed));
            if (!fixed.isWellFormed() || fixed.toWellFormed() !== fixed) throw new Error('not stable');
        }
        check('\u{10ffff}\ud800', '\u{10ffff}\ufffd');
        check('\udfff\u{10f800}', '\ufffd\u{10f800}');
        check('\ud800\udbfe\udc00\udfff', '\ufffd\u{10f800}\ufffd');
        check('\udc00x\ud800\ud800\udc00', '\ufffdx\ufffd\u{10000}');
        check('\u{10f800}\u{10ffff}', '\u{10f800}\u{10ffff}');
        'passed'
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        check(source, tier);
    }
}

fn check(source: &str, tier: Tier) {
    let mut engine = Engine::new();
    engine.set_tier(tier);
    engine.set_tier_threshold(0);
    match engine.eval(source, false).unwrap() {
        Completion::Value(value) => assert_eq!(value, "passed", "{tier:?}"),
        Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
    }
}
