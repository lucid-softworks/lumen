use lumen_runtime::{Completion, Runtime};

// Expected strings are the output of Node.js 26.15.1.
#[test]
fn numeric_separator_groups_numbers_and_bigints() {
    let source = r#"
        const util = require('node:util');
        const on = { numericSeparator: true };
        const check = (actual, expected) => {
            if (actual !== expected) throw Error(`expected ${expected}, got ${actual}`);
        };

        for (const [value, expected] of [
            [123, '123'], [-123, '-123'], [1234, '1_234'], [1234567.891, '1_234_567.891'],
            [-1234.5678, '-1_234.567_8'], [0.1234567, '0.123_456_7'], [1e21, '1e+21'],
            [NaN, 'NaN'], [-Infinity, '-Infinity'], [-1234n, '-1_234n'], [123n, '123n'],
            [[1234, 5678n], '[ 1_234, 5_678n ]'], [{ a: 12345.6789 }, '{ a: 12_345.678_9 }'],
            [new Map([[1234, 5678]]), 'Map(1) { 1_234 => 5_678 }'],
        ]) check(util.inspect(value, on), expected);

        for (const [directive, value, expected] of [
            ['%d', 1234567, '1_234_567'], ['%d', '1234567', '1_234_567'], ['%d', 1234567n, '1_234_567n'],
            ['%i', -1234.5678, '-1_234'], ['%i', 1234567n, '1_234_567n'], ['%f', '1234.5678', '1_234.567_8'],
            ['%s', 1234567, '1_234_567'], ['%s', 1234567n, '1_234_567n'], ['%s', '1234567', '1234567'],
            ['%O', { a: 1234 }, '{ a: 1_234 }'], ['%j', 1234567, '1234567'],
        ]) check(util.formatWithOptions(on, directive, value), expected);
        check(util.formatWithOptions(on, 'x', 12345, 12345n), 'x 12_345 12_345n');

        // Off by default.
        check(util.inspect(1234567.891), '1234567.891');
        check(util.inspect(-1234n, { numericSeparator: false }), '-1234n');
        check(util.format('%d %i %f %s', 1234567, 1234567n, 1234.5678, 1234567n), '1234567 1234567n 1234.5678 1234567n');
    "#;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}
