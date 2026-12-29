//! Sloppy functions own read-only `arguments` and `caller` properties, as in V8.
use lumen::{bytecode::Tier, Completion, Engine};

const HELPERS: &str = r#"
    function same(actual, expected, label) {
        if (!Object.is(actual, expected))
            throw new Error(label + ': got ' + String(actual) + ', expected ' + String(expected));
    }
    function throwsType(run, label) {
        try { run(); } catch (e) { same(e.name, 'TypeError', label); return; }
        throw new Error(label + ': did not throw');
    }
    function names(f) { return Reflect.ownKeys(f).map(String).join(); }
    function make() { return function (a, b) {}; }
    var ALL = 'length,name,arguments,caller,prototype';
"#;

fn check(source: &str) {
    check_in(&[Tier::Interp, Tier::Bytecode, Tier::Jit], source);
}

fn check_in(tiers: &[Tier], source: &str) {
    for &tier in tiers {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(&format!("{HELPERS}{source}\n'passed'"), false) {
            Ok(Completion::Value(v)) => assert_eq!(v, "passed", "{tier:?}"),
            Ok(Completion::Throw { name, message }) => panic!("{tier:?}: {name}: {message}"),
            Err(error) => panic!("{tier:?}: {error:?}"),
        }
    }
}

#[test]
fn only_sloppy_ordinary_functions_own_the_properties() {
    check(
        r#"
        function declared() {}
        same(names(declared), ALL, 'declaration');
        same(names(make()), ALL, 'closure');
        same(names(function ({ a }, b = 1, ...c) {}), ALL, 'complex parameters');
        same(names(Function('')), ALL, 'Function');
        same(names(Function('"use strict"')), 'length,name,prototype', 'strict Function');
        same(names(function () { 'use strict'; }), 'length,name,prototype', 'strict');
        same(names((function () { 'use strict'; return function () {}; })()),
            'length,name,prototype', 'nested strict');
        same(names(class {}), 'length,name,prototype', 'class');
        same(names(class { constructor() {} }), 'length,name,prototype', 'constructor');
        same(names(function* () {}), 'length,name,prototype', 'generator');
        same(names(async function* () {}), 'length,name,prototype', 'async generator');
        same(names(async function () {}), 'length,name', 'async');
        same(names(() => 1), 'length,name', 'arrow');
        same(names(async () => 1), 'length,name', 'async arrow');
        same(names({ m() {} }.m), 'length,name', 'method');
        var accessor = Object.getOwnPropertyDescriptor({ get x() { return 1; }, set x(v) {} }, 'x');
        same(names(accessor.get), 'length,name', 'getter');
        same(names(accessor.set), 'length,name', 'setter');
        same(names(declared.bind()), 'length,name', 'bound');
        same(names(Math.max), 'length,name', 'builtin');
        throwsType(function () { (function () { 'use strict'; }).caller; }, 'strict caller');
        throwsType(function () { Function.prototype.arguments; }, 'Function.prototype');
        "#,
    );
}

#[test]
fn own_keys_keep_their_order() {
    check(
        r#"
        function declared() {}
        for (var f of [declared, make()]) {
            Object.defineProperty(f, 'x', { value: 1 });
            same(names(f), ALL + ',x', 'definition');
            f.y = 2;
            f[1] = 3;
            same(names(f), '1,' + ALL + ',x,y', 'assignment');
            delete f.length;
            same(names(f), '1,name,arguments,caller,prototype,x,y', 'deletion');
            Object.defineProperty(f, 'length', { value: 1, configurable: true });
            same(names(f), '1,name,arguments,caller,prototype,x,y,length', 'redefinition');
        }
        var extended = [make(), make(), make()].map(function (f, i) { f.id = i; return f; });
        same(names(extended[2]), ALL + ',id', 'extended closure');
        same(extended[2].prototype.constructor, extended[2], 'extended prototype');
        same(Object.keys(Object.getOwnPropertyDescriptors(make())).join(), ALL, 'descriptors');
        same(names(new Proxy(make(), {})), ALL, 'proxy');
        var inherited = make(), seen = [];
        Object.setPrototypeOf(inherited, { caller: 1, arguments: 2, z: 3 });
        for (var key in inherited) seen.push(key);
        same(seen.join(), 'z', 'for-in');
        "#,
    );
}

#[test]
fn properties_are_read_only_and_permanent() {
    check(
        r#"
        function declared() {}
        for (var f of [declared, make()]) for (let key of ['arguments', 'caller']) {
            var d = Object.getOwnPropertyDescriptor(f, key);
            same(JSON.stringify(d),
                '{"value":null,"writable":false,"enumerable":false,"configurable":false}', key);
            same(key in f && Object.hasOwn(f, key) && !f.propertyIsEnumerable(key), true, 'has');
            same(delete f[key], false, 'delete');
            throwsType(function () { 'use strict'; delete f[key]; }, 'strict delete');
            for (var i = 0; i < 4; i++) f[key] = 1;
            same(f[key], null, 'assign');
            throwsType(function () { 'use strict'; f[key] = 1; }, 'strict assign');
            same(Reflect.set(f, key, 1), false, 'Reflect.set');
            same(Reflect.set({}, key, 1, f), false, 'Reflect.set receiver');
            throwsType(function () { Object.defineProperty(f, key, { value: 1 }); }, 'define');
            same(Reflect.defineProperty(f, key, { get() {} }), false, 'define accessor');
            same(Reflect.defineProperty(f, key, { get: undefined }), false, 'define undefined getter');
            same(Reflect.defineProperty(f, key, { value: null, writable: false }), true, 'same value');
            same(Reflect.defineProperty(f, key, {}), true, 'empty');

            var child = Object.create(f);
            same(child[key], null, 'inherited read');
            same(Object.hasOwn(child, key), false, 'inherited own');
            child[key] = 1;
            same(Object.hasOwn(child, key), false, 'inherited assign');
            same(Reflect.get(f, key, {}), null, 'Reflect.get receiver');

            var proxy = new Proxy(f, {
                get: function () { return null; },
                getOwnPropertyDescriptor: Reflect.getOwnPropertyDescriptor
            });
            same(proxy[key], null, 'proxy get');
            same(Object.getOwnPropertyDescriptor(proxy, key).value, null, 'proxy descriptor');
            throwsType(function () { new Proxy(f, { get: function () { return 1; } })[key]; }, 'proxy invariant');
        }
        same(Object.isFrozen(Object.freeze(f)) && Object.isSealed(f), true, 'frozen');
        same(f.caller, null, 'frozen read');
        "#,
    );
}

#[test]
fn values_follow_the_running_activation() {
    check(
        r#"
        function inner() {
            return [inner.caller, Reflect.get(inner, 'caller'),
                Object.getOwnPropertyDescriptor(inner, 'caller').value];
        }
        function outer() { var r = inner(4, 5); return r; }
        function strict() { 'use strict'; var r = inner(4, 5); return r; }
        for (var i = 0; i < 4; i++) {
            var r = outer();
            same(r[0] === outer && r[1] === outer, true, 'sloppy caller');
            // A permanent read-only property must keep reporting one value.
            same(r[2], null, 'descriptor');
            r = strict();
            same(r[0] === null && r[1] === null && r[2] === null, true, 'strict caller');
            same(inner.caller === null && inner.arguments === null, true, 'inactive');
        }

        // Defining the reported value must not replace the live one.
        same(Reflect.defineProperty(inner, 'caller', { value: null }), true, 'define');
        same(outer()[0], outer, 'after a definition');
        "#,
    );
}

#[test]
fn caches_do_not_confuse_functions_with_ordinary_objects() {
    check(
        r#"
        function read(o) { return o.arguments; }
        function write(o) { o.arguments = 7; return o.arguments; }
        var f = make();
        Object.setPrototypeOf(f, Object.prototype);
        for (var i = 0; i < 50; i++) {
            var plain = { length: 0, name: '', prototype: {} };
            same(read(plain), undefined, 'absent');
            same(write(plain), 7, 'created');
            same(read(plain), 7, 'present');
            same(read(f), null, 'function');
            same(write(f), null, 'function write');
        }
        "#,
    );
}

#[test]
fn arguments_reflect_the_youngest_activation() {
    check(
        r#"
        function probe(x) {
            if (x === 42) same(probe(7, 8), 7, 'recursive call');
            var a = probe.arguments;
            same(a.length, x === 42 ? 1 : 2, 'actual argument count');
            same(a.callee, probe, 'callee');
            return a[0];
        }
        var x = 99;
        for (var i = 0; i < 50; i++) same(probe(42), 42, 'outer call');
        same(probe.arguments, null, 'inactive');
        function byKey(x) { return Reflect.get(byKey, 'arguments')[0]; }
        function rest(...xs) { return rest.arguments.length; }
        same(byKey(13), 13, 'literal key');
        same(rest(1, 2, 3), 3, 'rest');
        function inner() {
            return [inner.arguments, Reflect.get(inner, 'arguments')];
        }
        for (var value of inner(4, 5)) same(value.length === 2 && value[1] === 5, true, 'arguments');
        same(inner.arguments, null, 'inactive');
        "#,
    );
}
