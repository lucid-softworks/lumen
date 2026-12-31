use lumen_runtime::Runtime;

#[test]
fn inspect_hidden_properties_and_wrapping() {
    Runtime::new().eval_module(r#"
        import assert from 'node:assert';
        import { inspect, format } from 'node:util';
        assert.strictEqual(format('%o',[1,2]), '[ 1, 2, [length]: 2 ]');
        assert.strictEqual(format('%O',[1,2]), '[ 1, 2 ]');
        const hidden = Object.defineProperty({},'secret',{get(){ throw Error('getter ran'); }});
        assert.strictEqual(format('%o',hidden), '{ [secret]: [Getter] }');
        assert.strictEqual(inspect(hidden), '{}');
        const a = 'a'.repeat(40), b = 'b'.repeat(42);
        assert.strictEqual(inspect({a,b}), "{\n  a: '"+a+"',\n  b: '"+b+"'\n}");
        assert.strictEqual(inspect([a,b]), "[\n  '"+a+"',\n  '"+b+"'\n]");
        assert.strictEqual(inspect([a,b],{breakLength: Infinity}), "[ '"+a+"', '"+b+"' ]");
        assert.strictEqual(inspect({a:[1,2]}, {breakLength: 5}), "{\n  a: [\n    1,\n    2\n  ]\n}");
    "#, "inspect.mjs").unwrap();
}
