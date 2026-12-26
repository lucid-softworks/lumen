use lumen_runtime::{Completion, Runtime};

#[test]
fn util_inspect_preserves_constructor_names_and_symbol_visibility() {
    let source = r#"
        const { inspect } = require('node:util');
        class Box { x = 1 }
        const record = { [Symbol('s')]: 1 };
        Object.defineProperty(record, Symbol('hidden'), { value: 2 });
        const cases = [
            [inspect(new Box(), { depth: -1 }), '[Box]'],
            [inspect({ box: new Box() }, { depth: 0 }), '{ box: [Box] }'],
            [inspect({ x: 1 }, { depth: -1 }), '[Object]'],
            [inspect([1], { depth: -1 }), '[Array]'],
            [inspect(record), '{ Symbol(s): 1 }'],
            [inspect(record, { showHidden: true }), '{ Symbol(s): 1, [Symbol(hidden)]: 2 }'],
        ];
        for (const [actual, expected] of cases) {
            if (actual !== expected) throw Error(`expected ${expected}, got ${actual}`);
        }
    "#;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}
