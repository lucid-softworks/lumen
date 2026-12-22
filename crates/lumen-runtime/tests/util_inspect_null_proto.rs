use lumen_runtime::{Completion, Runtime};

#[test]
fn util_inspect_preserves_null_prototype_map_set_and_arraybuffer() {
    let source = r#"
        const { inspect } = require('node:util');

        const m = new Map([[1, 2]]);
        Object.setPrototypeOf(m, null);
        const mOut = inspect(m);
        if (!mOut.includes('Map(1)') || !mOut.includes('null prototype') || !mOut.includes('1 => 2')) {
            throw Error(`unexpected null-proto Map inspect: ${mOut}`);
        }

        const s = new Set([1]);
        Object.setPrototypeOf(s, null);
        const sOut = inspect(s);
        if (!sOut.includes('Set(1)') || !sOut.includes('null prototype') || !sOut.includes('{ 1 }')) {
            throw Error(`unexpected null-proto Set inspect: ${sOut}`);
        }

        const ab = new ArrayBuffer(3);
        Object.setPrototypeOf(ab, null);
        const abOut = inspect(ab);
        if (!abOut.includes('ArrayBuffer') || !abOut.includes('null prototype') || !abOut.includes('00 00 00')) {
            throw Error(`unexpected null-proto ArrayBuffer inspect: ${abOut}`);
        }

        // Normal Map and Set keep their standard formatting.
        if (inspect(new Map([[1, 2]])) !== 'Map(1) { 1 => 2 }') {
            throw Error(`normal Map inspect changed: ${inspect(new Map([[1, 2]]))}`);
        }
        if (inspect(new Set([1])) !== 'Set(1) { 1 }') {
            throw Error(`normal Set inspect changed: ${inspect(new Set([1]))}`);
        }
    "#;
    if let Completion::Throw { name, message } = Runtime::new().eval(source).unwrap() {
        panic!("{name}: {message}");
    }
}
