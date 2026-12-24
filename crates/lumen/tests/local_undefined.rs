use lumen::{bytecode::Tier, Completion, Engine};

// Each case is a source of its own: one binding decides how the whole source reads `undefined`.
const CASES: &[(&str, &str)] = &[
    (
        "(function (x, undefined) { return x === undefined; })(1, 1)",
        "true",
    ),
    (
        "(function (x, undefined) { return x === undefined; })(void 0, 1)",
        "false",
    ),
    (
        "const f = function* undefined() { yield typeof undefined; }; f().next().value",
        "function",
    ),
    (
        "const f = function* named() { yield named; }; f().next().value === f",
        "true",
    ),
    ("(function (undefined) { return undefined; })(1)", "1"),
    ("(undefined => undefined)(2)", "2"),
    ("((a, undefined) => undefined)(0, 3)", "3"),
    (
        "(function ({ undefined }) { return undefined; })({ undefined: 4 })",
        "4",
    ),
    (
        "(function ({ undefined = 5 }) { return undefined; })({})",
        "5",
    ),
    (
        "(function ({ a: [undefined] }) { return undefined; })({ a: [6] })",
        "6",
    ),
    (
        "(function (...undefined) { return undefined.length; })(1, 2)",
        "2",
    ),
    (
        "(function ({ ...undefined }) { return undefined.x; })({ x: 7 })",
        "7",
    ),
    (
        "(function (undefined) { return typeof undefined; })(1)",
        "number",
    ),
    (
        "(function (undefined) { return undefined(); })(() => 8)",
        "8",
    ),
    (
        "(function (undefined) { return (() => undefined)(); })(9)",
        "9",
    ),
    (
        "(function (undefined) { return `${undefined}`; })(10)",
        "10",
    ),
    (
        "(function (undefined, x = undefined) { return x; })(11)",
        "11",
    ),
    (
        "(function (undefined) { undefined = 12; return undefined; })(1)",
        "12",
    ),
    (
        "(function (undefined) { return eval('undefined'); })(13)",
        "13",
    ),
    ("new Function('undefined', 'return undefined')(14)", "14"),
    ("with ({ undefined: 15 }) undefined", "15"),
    (
        "(function undefined() { return typeof undefined; })()",
        "function",
    ),
    (
        "(class undefined { static self() { return typeof undefined; } }).self()",
        "function",
    ),
    ("{ let undefined = 16; undefined }", "16"),
    (
        "(() => { for (const undefined of [17]) return undefined; })()",
        "17",
    ),
    (
        "(() => { try { throw 18; } catch (undefined) { return undefined; } })()",
        "18",
    ),
    // A use before the binding, and through a closure created before it.
    (
        "(() => { const a = undefined; var undefined = 19; return [a, undefined].join(); })()",
        ",19",
    ),
    (
        "(() => { const read = () => undefined; let undefined = 20; return read(); })()",
        "20",
    ),
    // Every form of assignment to the binding.
    (
        "(function (undefined) { undefined++; undefined += 2; return undefined; })(18)",
        "21",
    ),
    (
        "(function (undefined) { [undefined] = [22]; return undefined; })(1)",
        "22",
    ),
    (
        "(function (undefined) { ({ undefined } = { undefined: 23 }); return undefined; })(1)",
        "23",
    ),
    (
        "(function (undefined) { for (undefined of [24]); return undefined; })(1)",
        "24",
    ),
    // A sloppy direct eval declares the binding in the function that calls it.
    (
        "(function () { eval('var undefined = 42'); return undefined; })()",
        "42",
    ),
    (
        "(function () { const a = undefined; (eval)('var undefined = 43'); return [a, undefined].join(); })()",
        ",43",
    ),
    (
        "(function () { eval('function undefined() {}'); return (() => typeof undefined)(); })()",
        "function",
    ),
    (
        "(function () { `${eval('var undefined = 44')}`; return undefined; })()",
        "44",
    ),
    (
        "(function (a = eval('var undefined = 45'), b = undefined) { return b; })()",
        "45",
    ),
    // A strict eval keeps the binding to itself, and an indirect one runs in the global scope.
    (
        "(function () { 'use strict'; eval('var undefined = 42'); return typeof undefined; })()",
        "undefined",
    ),
    (
        "(function () { eval('\"use strict\"; var undefined = 42'); return typeof undefined; })()",
        "undefined",
    ),
    (
        "(function () { eval('\"use strict\"; var undefined = 46; this.seen = undefined'); return seen; })()",
        "46",
    ),
    (
        "(function () { try { (0, eval)('var undefined = 42'); } catch {} return typeof undefined; })()",
        "undefined",
    ),
    // The global value cannot be changed.
    (
        "undefined++; [undefined] = [1]; typeof undefined",
        "undefined",
    ),
    (
        "'use strict'; try { [undefined] = [1]; } catch (e) { e.name }",
        "TypeError",
    ),
    // Outside the scope of the binding the global value is unchanged.
    ("(function (undefined) {})(1); undefined", "undefined"),
    (
        "(function (undefined) {})(1); [void 0, 0].map(x => x === undefined).join()",
        "true,false",
    ),
];

#[test]
fn a_local_binding_named_undefined_is_read() {
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        // Run cold on the interpreter first, then compiled from the first call.
        for threshold in [u32::MAX, 0] {
            for (source, expected) in CASES {
                let mut engine = Engine::new();
                engine.set_tier(tier);
                engine.set_tier_threshold(threshold);
                match engine.eval(source, false).unwrap() {
                    Completion::Value(value) => {
                        assert_eq!(value, *expected, "{tier:?} {threshold}: {source}")
                    }
                    Completion::Throw { name, message } => {
                        panic!("{tier:?} {threshold}: {source}: {name}: {message}")
                    }
                }
            }
        }
    }
}

#[test]
fn an_import_named_undefined_is_read() {
    for import in [
        "import { undefined } from 'dep';",
        "import { value as undefined } from 'dep';",
        "import undefined from 'dep';",
        "import * as ns from 'dep'; const { undefined } = ns;",
    ] {
        let source = format!("{import} if (undefined !== 3) throw new Error('constant');");
        for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
            let mut engine = Engine::new();
            engine.set_tier(tier);
            let loader = |specifier: &str, _: &str| {
                let source =
                    "const value = 3; export { value, value as undefined, value as default };";
                Some((specifier.to_string(), source.to_string()))
            };
            match engine.eval_module(&source, "/main.js", loader).unwrap() {
                Completion::Value(_) => {}
                Completion::Throw { name, message } => {
                    panic!("{tier:?}: {import}: {name}: {message}")
                }
            }
        }
    }
}
