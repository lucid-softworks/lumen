use lumen_runtime::{Completion, Runtime};

// Expected strings are the output of Node.js 26.15.1.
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
            [new Proxy(Object(5), {}), 'Proxy([Number: 5])'],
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

        // The built-in prototypes hold a primitive too, but print as objects.
        for (const { prototype } of [Number, String, Boolean]) check(util.inspect(prototype).includes(':'), false);

        // Neither a patched prototype nor a getter runs.
        const get = () => { throw Error('getter ran'); };
        const { defineProperty } = Object;
        Number.prototype.valueOf = () => { throw Error('valueOf ran'); };
        check(util.inspect(defineProperty(Object(7), 'constructor', { get })), '[Number: 7]');
        check(util.inspect(defineProperty(Object(7), 'constructor', { value: { get prototype() { return get(); } } })), '[Number: 7]');
        defineProperty(Number.prototype, 'length', { get });
        defineProperty(Number.prototype, Symbol.toStringTag, { get });
        check(util.inspect(Object(7)), '[Number: 7]');
        check(util.inspect(assign(Object(7), { x: 1 })), '[Number: 7] { x: 1 }');
        check(util.inspect({ a: setPrototypeOf(assign(Object(7), { x: 1 }), null) }, { depth: 0 }), '{ a: [Number: null prototype] }');
    "#;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}
