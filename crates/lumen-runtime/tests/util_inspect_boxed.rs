use lumen_runtime::{Completion, Runtime};

// Expected strings are the output of Node 24.14.1.
#[test]
fn inspect_shows_the_primitive_inside_a_boxed_value() {
    let source = r#"
        const util = require('node:util');
        const { assign, setPrototypeOf } = Object;
        const check = (actual, expected) => {
            if (actual !== expected) throw Error(`expected ${expected}, got ${actual}`);
        };
        class Count extends Number {}

        for (const [value, expected, options] of [
            [Object(1), '[Number: 1]'], [Object(-0), '[Number: -0]'], [Object("it's"), `[String: "it's"]`],
            [Object(false), '[Boolean: false]'], [Object(1n), '[BigInt: 1n]'],
            [Object(Symbol('q')), '[Symbol: Symbol(q)]'], [new Count(3), '[Number (Count): 3]'],
            [setPrototypeOf(Object('ab'), null), "[String (null prototype): 'ab']"],
            [setPrototypeOf(Object(Symbol('a')), null), '[Symbol (null prototype): Symbol(a)]'],
            [new Proxy(Object(5), {}), '[Number: 5]'],
            [[Object(1), { a: Object('') }], "[ [Number: 1], { a: [String: ''] } ]"],
            [new Map([[Object(1), Object('k')]]), "Map(1) { [Number: 1] => [String: 'k'] }"],
            [Object(12345), '[Number: 12_345]', { numericSeparator: true }],

            // Own properties follow the label, without the characters of a string.
            [assign(Object('ab'), { x: 1, 5: 2 }), "[String: 'ab'] { '5': 2, x: 1 }"],
            [assign(Object('ab'), { [Symbol('t')]: 1 }), "[String: 'ab'] { Symbol(t): 1 }"],
            [Object('ab'), "[String: 'ab'] { [length]: 2 }", { showHidden: true }],
            [assign(Object(1), { valueOf() { return 9; } }), '[Number: 1] { valueOf: [Function: valueOf] }'],
            [assign(Object(2), { [Symbol.toStringTag]: 'Object' }), "[Number: 2] { Symbol(Symbol.toStringTag): 'Object' }"],

            // Past the depth limit, only a value with properties is shortened.
            [{ a: Object(1) }, '{ a: [Number: 1] }', { depth: 0 }],
            [{ a: assign(new Count(1), { x: 1 }) }, '{ a: [Count] }', { depth: 0 }],
            [{ a: setPrototypeOf(assign(Object(1), { x: 1 }), null) }, '{ a: [Number: null prototype] }', { depth: 0 }],

            // Objects that only look like a boxed value.
            [Object.create(Number.prototype), 'Number {}'], [{ [Symbol.toStringTag]: 'Number' }, "{ Symbol(Symbol.toStringTag): 'Number' }"],
        ]) check(util.inspect(value, options), expected);

        check(util.format('%s %O', Object('s'), Object(4)), "[String: 's'] [Number: 4]");

        // Neither a patched prototype nor a getter runs.
        Number.prototype.valueOf = () => { throw Error('valueOf ran'); };
        check(util.inspect(Object.defineProperty(Object(7), 'constructor', { get() { throw Error('getter ran'); } })), '[Number: 7]');
    "#;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}
