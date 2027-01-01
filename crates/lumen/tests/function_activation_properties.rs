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
fn arguments_reflect_the_running_activation_across_tiers() {
    check(
        r#"
        var innerCalls = 0;
        function recursiveProbe(x) {
            if (x !== 42) innerCalls++;
            if (x === 42) same(recursiveProbe(7, 8), 7, 'recursive call');
            var a = recursiveProbe.arguments;
            same(a.length, x === 42 ? 1 : 2, 'actual argument count');
            same(a.callee, recursiveProbe, 'callee');
            return a[0];
        }
        var x = 99;
        for (var i = 0; i < 50; i++) same(recursiveProbe(42), 42, 'outer call');
        same(innerCalls, 50, 'recursive calls executed');
        same(recursiveProbe.arguments, null, 'inactive');
        function byKey(x) { return Reflect.get(byKey, 'arguments')[0]; }
        function rest(...xs) { return rest.arguments.length; }
        same(byKey(13), 13, 'literal key');
        same(rest(1, 2, 3), 3, 'rest');
        function inner() {
            return [inner.arguments, Reflect.get(inner, 'arguments')];
        }
        for (var i = 0; i < 64; i++) {
            for (var value of inner(i, i + 1)) {
                same(value.length === 2 && value[0] === i && value[1] === i + 1, true, 'inner args');
                same(value.callee, inner, 'inner callee');
            }
            same(inner.arguments, null, 'inner inactive');
        }

        // Exact issue #1338 reproduction (warmed across tiers).
        function probe(x) { var a = probe.arguments; return a && a[0]; }
        for (var i = 0; i < 2000; ++i) same(probe(i), i, 'probe warmup');
        same(probe(42), 42, 'probe 42');
        same(probe.arguments, null, 'probe inactive');

        // Callee reading caller's arguments when caller never mentions `arguments`.
        function inspectOuter() { return outer.arguments; }
        function outer(a, b) { return inspectOuter(); }
        for (var i = 0; i < 200; i++) {
            var oa = outer(i, i + 10);
            same(oa.length, 2, 'outer len');
            same(oa[0], i, 'outer[0]');
            same(oa[1], i + 10, 'outer[1]');
            same(oa.callee, outer, 'outer callee');
        }
        same(outer.arguments, null, 'outer inactive');

        // Surplus arguments beyond declared parameters (including object values).
        function extra(a) { return extra.arguments; }
        for (var i = 0; i < 200; i++) {
            var tag = { id: i };
            var ea = extra(i, 'mid', tag);
            same(ea.length, 3, 'extra len');
            same(ea[0], i, 'extra[0]');
            same(ea[1], 'mid', 'extra[1]');
            same(ea[2], tag, 'extra[2]');
        }
        same(extra.arguments, null, 'extra inactive');

        // Fewer arguments than declared parameters.
        function fewer(a, b) { return fewer.arguments; }
        for (var i = 0; i < 200; i++) {
            var fa = fewer(i);
            same(fa.length, 1, 'fewer len');
            same(fa[0], i, 'fewer[0]');
            same(1 in fa, false, 'fewer hole');
        }

        // Parameter mutations and unmapped snapshot semantics (matching V8/Node).
        function mutateBefore(a) { a = 99; return mutateBefore.arguments[0]; }
        function mutateAfter(a) { var x = mutateAfter.arguments; a = 99; return x[0]; }
        function mutateObj(a) { mutateObj.arguments[0] = 99; return a; }
        function identity(a) { return identity.arguments === identity.arguments; }
        for (var i = 0; i < 200; i++) {
            same(mutateBefore(10), 99, 'mutateBefore');
            same(mutateAfter(10), 10, 'mutateAfter');
            same(mutateObj(10), 10, 'mutateObj');
            same(identity(10), false, 'identity');
        }

        // Captured (context-backed) parameter keeps original passed value on fn.arguments,
        // matching V8/Node (`[i + 5, i]`).
        function captured(a) {
            var read = function () { return a; };
            a = a + 5;
            return [read(), captured.arguments[0]];
        }
        for (var i = 0; i < 200; i++) {
            var cr = captured(i);
            same(cr[0], i + 5, 'captured closure');
            same(cr[1], i, 'captured arguments');
        }

        // Duplicate parameter names: only the last occurrence aliases the parameter.
        function dup(a, a) { a = 99; return dup.arguments; }
        for (var i = 0; i < 200; i++) {
            var da = dup(1, 2);
            same(da.length, 2, 'dup len');
            same(da[0], 1, 'dup[0]');
            same(da[1], 99, 'dup[1]');
        }

        // Recursive calls expose the youngest active invocation.
        function rec(n) {
            if (n === 0) return rec.arguments[0];
            var sub = rec(n - 1);
            return sub + ':' + rec.arguments[0];
        }
        for (var i = 0; i < 200; i++) same(rec(3), '0:1:2:3', 'recursive');
        same(rec.arguments, null, 'rec inactive');

        // Complex parameters (defaults, rest, destructuring) expose original passed arguments.
        function withDefault(a = 7, ...rest) { return withDefault.arguments; }
        for (var i = 0; i < 200; i++) {
            var wa = withDefault(undefined, i, i + 1);
            same(wa.length, 3, 'complex len');
            same(wa[0], undefined, 'complex[0]');
            same(wa[1], i, 'complex[1]');
            same(wa[2], i + 1, 'complex[2]');
            throwsType(function () { wa.callee; }, 'complex callee');
        }
        function destructured({ x }) { return destructured.arguments; }
        for (var i = 0; i < 200; i++) {
            var obj = { x: i };
            var dsa = destructured(obj, 'extra');
            same(dsa.length, 2, 'destructured len');
            same(dsa[0], obj, 'destructured[0]');
            same(dsa[1], 'extra', 'destructured[1]');
        }

        // Inlined sloppy function (self-read and callee-read).
        function readHelper() { return inlineHelper.arguments; }
        function inlineHelper(x, y) { return readHelper(); }
        function inlineCaller(n) { return inlineHelper(n, n + 1); }
        for (var i = 0; i < 600; i++) {
            var ia = inlineCaller(i);
            same(ia.length, 2, 'inlined len');
            same(ia[0], i, 'inlined[0]');
            same(ia[1], i + 1, 'inlined[1]');
        }
        function inlineSelf(x) { return inlineSelf.arguments[0]; }
        function inlineSelfCaller(n) { return inlineSelf(n + 3); }
        for (var i = 0; i < 600; i++) {
            same(inlineSelfCaller(i), i + 3, 'inlined self');
        }

        // Constructor calls and exception unwinding.
        function Ctor(x, y) { this.args = Ctor.arguments; }
        for (var i = 0; i < 200; i++) {
            var inst = new Ctor(i, i + 2);
            same(inst.args.length, 2, 'ctor len');
            same(inst.args[0], i, 'ctor[0]');
            same(inst.args[1], i + 2, 'ctor[1]');
        }
        same(Ctor.arguments, null, 'ctor inactive');

        function throwsAfter(x) {
            same(throwsAfter.arguments[0], x, 'before throw');
            throw new Error('boom');
        }
        for (var i = 0; i < 50; i++) {
            try { throwsAfter(i); } catch (e) {}
            same(throwsAfter.arguments, null, 'after throw');
        }

        // Loop-mutated parameter and 0-param function that reassigns local `arguments`.
        function loopMut(a) {
            for (var k = 0; k < 10; k++) a += 1;
            return loopMut.arguments[0];
        }
        for (var i = 0; i < 300; i++) same(loopMut(i), i + 10, 'loopMut');

        function both() {
            var x = arguments[0];
            arguments = 123;
            var a = both.arguments;
            return x === a[0] && a[1] === x + 1 && a.length === 2;
        }
        for (var i = 0; i < 300; i++) same(both(i, i + 1), true, 'both');
        same(both.arguments, null, 'both inactive');

        // Fused nested-array methods keep direct kernel entry on valid inputs
        // and still expose live fn.arguments when a guard miss runs JS (e.g. a getter).
        function Block() { this.mask = 255; this.shift = 2; }
        Block.prototype.unpack = function (a, b, n) {
            for (var j = 0; j < n; ++j)
                for (var i = 0; i < n; ++i)
                    b[j * n + i] = ((a[j * n + i] >> this.shift) & this.mask) + (a[j * n + i] & 3);
        };
        Block.prototype.mix = function (a, b, n) {
            for (var j = 0; j < n; ++j)
                for (var i = 0; i < n; ++i)
                    a[j * n + i] = ((b[j * n + i] << this.shift) ^ a[j * n + i]) & this.mask;
        };
        Block.prototype.run = function (a, b, n) {
            this.unpack(a, b, n);
            this.mix(a, b, n);
        };
        var blk = new Block();
        var arrA = new Array(9).fill(0);
        var arrB = new Array(9).fill(0);
        for (var i = 0; i < 100; ++i) {
            blk.unpack(arrA, arrB, 3);
            blk.mix(arrA, arrB, 3);
        }
        function driveBlock() {
            for (var i = 0; i < 400; ++i) blk.run(arrA, arrB, 3);
        }
        driveBlock();
        arrA[1] = 7;
        blk.run(arrA, arrB, 3);
        same(arrA[1], 23, 'block fused a[1]');
        same(arrB[1], 4, 'block fused b[1]');
        var observedRunArgs = null;
        Object.defineProperty(blk, 'mix', {
            get: function () {
                observedRunArgs = Block.prototype.run.arguments;
                return Block.prototype.mix;
            },
        });
        blk.run(arrA, arrB, 3, 'surplus');
        same(observedRunArgs.length, 4, 'block guard-miss arguments length');
        same(observedRunArgs[0], arrA, 'block guard-miss arguments[0]');
        same(observedRunArgs[1], arrB, 'block guard-miss arguments[1]');
        same(observedRunArgs[2], 3, 'block guard-miss arguments[2]');
        same(observedRunArgs[3], 'surplus', 'block guard-miss surplus arg');
        same(Block.prototype.run.arguments, null, 'block run inactive');

        // Reflected snapshots use the realm's original %Array.prototype.values% intrinsic
        // even if `Array.prototype.values` is replaced mid-call or before entry, while still
        // returning a fresh object on repeated reads.
        const origArrayValues = Array.prototype.values;
        function iterMutatedMidCall(x) {
            const a = arguments;
            try {
                Array.prototype.values = null;
                const b = iterMutatedMidCall.arguments;
                const c = iterMutatedMidCall.arguments;
                return [
                    a[Symbol.iterator] === origArrayValues,
                    b[Symbol.iterator] === origArrayValues,
                    c[Symbol.iterator] === origArrayValues,
                    b !== c,
                    [...b][0],
                ];
            } finally {
                Array.prototype.values = origArrayValues;
            }
        }
        function iterMutatedBeforeCall(x) {
            const b = iterMutatedBeforeCall.arguments;
            const c = iterMutatedBeforeCall.arguments;
            return [
                b[Symbol.iterator] === origArrayValues,
                b !== c,
                [...b][0],
            ];
        }
        for (let i = 0; i < 200; i++) {
            const r = iterMutatedMidCall(42 + i);
            same(r[0], true, 'mid-call arguments iterator');
            same(r[1], true, 'mid-call reflected iterator');
            same(r[2], true, 'mid-call second reflected iterator');
            same(r[3], true, 'mid-call fresh snapshot');
            same(r[4], 42 + i, 'mid-call spread value');
        }
        try {
            Array.prototype.values = null;
            for (let i = 0; i < 50; i++) {
                const r = iterMutatedBeforeCall(100 + i);
                same(r[0], true, 'pre-call reflected iterator');
                same(r[1], true, 'pre-call fresh snapshot');
                same(r[2], 100 + i, 'pre-call spread value');
            }
        } finally {
            Array.prototype.values = origArrayValues;
        }
        "#,
    );
}

#[test]
fn context_backed_parameters_keep_original_arguments_like_node() {
    check(
        r#"
        function pair(actual, expected, label) {
            same(JSON.stringify(actual), JSON.stringify(expected), label);
        }

        // Captured parameter reassigned directly (hot across all tiers): Node gives [8, 1].
        function capturedAssign(x) {
            const read = () => x;
            x = 8;
            return [read(), capturedAssign.arguments[0]];
        }
        for (let i = 0; i < 1000; i++) pair(capturedAssign(1), [8, 1], 'capturedAssign');

        // Captured parameter mutated via mapped `arguments[0] = 4`: Node gives [4, 4, 1].
        function capturedArgWrite(x) {
            const read = () => x;
            arguments[0] = 4;
            return [x, read(), capturedArgWrite.arguments[0]];
        }
        for (let i = 0; i < 200; i++) pair(capturedArgWrite(1), [4, 4, 1], 'capturedArgWrite');

        // Uncaptured parameter mutated via mapped `arguments[0] = 4`: Node gives [4, 1].
        function mappedArgWrite(x) {
            arguments[0] = 4;
            return [x, mappedArgWrite.arguments[0]];
        }
        for (let i = 0; i < 200; i++) pair(mappedArgWrite(1), [4, 1], 'mappedArgWrite');

        // Mentioning `arguments` context-allocates simple params even when mutated via `x = 8`.
        function mappedMention(x, y) {
            void arguments;
            x = 8;
            y = 20;
            return [x, y, mappedMention.arguments[0], mappedMention.arguments[1]];
        }
        for (let i = 0; i < 200; i++) pair(mappedMention(1, 2), [8, 20, 1, 2], 'mappedMention');

        // Mixed: `x` captured (context-backed -> original 1), `y` ordinary local slot (-> 20).
        function mixed(x, y) {
            const read = () => x;
            x = 10;
            y = 20;
            return [read(), y, mixed.arguments[0], mixed.arguments[1]];
        }
        for (let i = 0; i < 500; i++) pair(mixed(1, 2), [10, 20, 1, 20], 'mixed');

        // Captured duplicate parameters keep both original passed arguments: [99, 1, 2].
        function dupCaptured(a, a) {
            const read = () => a;
            a = 99;
            return [read(), dupCaptured.arguments[0], dupCaptured.arguments[1]];
        }
        for (let i = 0; i < 300; i++) pair(dupCaptured(1, 2), [99, 1, 2], 'dupCaptured');

        // Captured parameter mutated inside closure before reading fn.arguments.
        function closureWrite(x) {
            const set = (v) => { x = v; };
            set(9);
            return [x, closureWrite.arguments[0]];
        }
        for (let i = 0; i < 500; i++) pair(closureWrite(1), [9, 1], 'closureWrite');

        // Object argument retained in positional slot even after captured binding is overwritten.
        function capturedObject(x) {
            const read = () => x;
            x = { v: 2 };
            return [read().v, capturedObject.arguments[0]];
        }
        for (let i = 0; i < 300; i++) {
            const orig = { v: i };
            const res = capturedObject(orig);
            same(res[0], 2, 'capturedObject mutated');
            same(res[1], orig, 'capturedObject original');
        }

        // Helper callee observing caller's arguments: captured -> 1, ordinary -> 8.
        function readCapCaller() { return capCaller.arguments[0]; }
        function capCaller(x) { const r = () => x; x = 8; return [r(), readCapCaller()]; }
        function readPlainCaller() { return plainCaller.arguments[0]; }
        function plainCaller(x) { x = 8; return [x, readPlainCaller()]; }
        for (let i = 0; i < 500; i++) {
            pair(capCaller(1), [8, 1], 'capCaller');
            pair(plainCaller(1), [8, 8], 'plainCaller');
        }

        // Inner shadowed `x` does NOT context-allocate outer parameter `x`.
        function innerParamShadow(x) {
            const g = (x) => x;
            x = 8;
            return [g(2), x, innerParamShadow.arguments[0]];
        }
        function innerBlockShadow(x) {
            { let x = 2; const g = () => x; void g; }
            x = 8;
            return [x, innerBlockShadow.arguments[0]];
        }
        for (let i = 0; i < 300; i++) {
            pair(innerParamShadow(1), [2, 8, 8], 'innerParamShadow');
            pair(innerBlockShadow(1), [8, 8], 'innerBlockShadow');
        }

        // Direct eval and `with` referencing `x` context-allocate `x`; `with` not mentioning `x` does not.
        function directEval(x) { eval(''); x = 8; return [x, directEval.arguments[0]]; }
        function nestedEval(x) { function inner() { eval(''); } x = 8; return [x, nestedEval.arguments[0]]; }
        function withRef(x) { with ({}) { x = 8; } return [x, withRef.arguments[0]]; }
        function withNoRef(x) { with ({}) {} x = 8; return [x, withNoRef.arguments[0]]; }
        for (let i = 0; i < 50; i++) {
            pair(directEval(1), [8, 1], 'directEval');
            pair(nestedEval(1), [8, 1], 'nestedEval');
            pair(withRef(1), [8, 1], 'withRef');
            pair(withNoRef(1), [8, 8], 'withNoRef');
        }

        // Shadowed `arguments` vs bare/initialized `var arguments` vs arrow capturing `arguments`.
        function paramNamedArguments(arguments) { arguments = 8; return [arguments, paramNamedArguments.arguments[0]]; }
        function bareVarArguments(x) { var arguments; x = 8; return [x, bareVarArguments.arguments[0]]; }
        function initVarArguments(x) { var arguments = 5; x = 8; return [x, initVarArguments.arguments[0]]; }
        function letArguments(x) { let arguments = 5; x = 8; return [x, letArguments.arguments[0]]; }
        function fnArguments(x) { function arguments() {} x = 8; return [x, fnArguments.arguments[0]]; }
        function fnArgumentsWithRef(x) { function arguments() {} void arguments; x = 8; return [x, fnArgumentsWithRef.arguments[0]]; }
        function arrowUsesArguments(x) { const a = () => arguments[0]; x = 8; return [x, a(), arrowUsesArguments.arguments[0]]; }
        for (let i = 0; i < 50; i++) {
            pair(paramNamedArguments(1), [8, 8], 'paramNamedArguments');
            pair(bareVarArguments(1), [8, 8], 'bareVarArguments');
            pair(initVarArguments(1), [8, 1], 'initVarArguments');
            pair(letArguments(1), [8, 8], 'letArguments');
            pair(fnArguments(1), [8, 8], 'fnArguments');
            pair(fnArgumentsWithRef(1), [8, 1], 'fnArgumentsWithRef');
            pair(arrowUsesArguments(1), [8, 8, 1], 'arrowUsesArguments');
        }

        // Strict block / arrow / switch / class scopes and Annex B.3.3 block-function hoisting rules:
        // only sloppy plain functions not blocked by an enclosing lexical hoist out of a block.
        function strictBlock(x) {
            function inner() {
                "use strict";
                { function x() {} }
                return x;
            }
            x = 8;
            return [inner(), strictBlock.arguments[0]];
        }
        function strictArrowBlock(x) {
            const inner = () => {
                "use strict";
                { function x() {} }
                return x;
            };
            x = 8;
            return [inner(), strictArrowBlock.arguments[0]];
        }
        function strictSwitchBlock(x) {
            function inner() {
                "use strict";
                switch (1) { case 1: function x() {} }
                return x;
            }
            x = 8;
            return [inner(), strictSwitchBlock.arguments[0]];
        }
        function sloppyBlockGenerator(x) {
            function inner() {
                { function* x() {} }
                return x;
            }
            x = 8;
            return [inner(), sloppyBlockGenerator.arguments[0]];
        }
        function sloppyBlockAsync(x) {
            function inner() {
                { async function x() {} }
                return x;
            }
            x = 8;
            return [inner(), sloppyBlockAsync.arguments[0]];
        }
        function sloppyBlockBlockedByLet(x) {
            function inner() {
                { let x = 1; { function x() {} } }
                return x;
            }
            x = 8;
            return [inner(), sloppyBlockBlockedByLet.arguments[0]];
        }
        function sloppySwitchBlockedByGenerator(x) {
            function inner() {
                switch (1) { case 1: function* x() {} { function x() {} } }
                return x;
            }
            x = 8;
            return [inner(), sloppySwitchBlockedByGenerator.arguments[0]];
        }
        function sloppyTryBlockedByGenerator(x) {
            function inner() {
                try { function* x() {} { function x() {} } } catch {}
                return x;
            }
            x = 8;
            return [inner(), sloppyTryBlockedByGenerator.arguments[0]];
        }
        function classMethodBlock(x) {
            class C { m() { { function x() {} } return x; } }
            x = 8;
            return [new C().m(), classMethodBlock.arguments[0]];
        }
        function classExprMethodBlock(x) {
            const C = class { m() { { function x() {} } return x; } };
            x = 8;
            return [new C().m(), classExprMethodBlock.arguments[0]];
        }
        function classFieldBlock(x) {
            class C { v = (() => { { function x() {} } return x; })(); }
            x = 8;
            return [new C().v, classFieldBlock.arguments[0]];
        }
        function classStaticBlock(x) {
            let r;
            class C { static { { function x() {} } r = x; } }
            x = 8;
            return [r, classStaticBlock.arguments[0]];
        }
        function blockFnArguments(x) {
            { function arguments() {} }
            x = 8;
            return [x, blockFnArguments.arguments[0]];
        }
        // Controls: sloppy plain block function and strict top-level function DO shadow `x`,
        // and non-hoisting block `arguments` declarations do NOT context-allocate `x`.
        function sloppyBlockPlainShadows(x) {
            function inner() {
                { function x() {} }
                return typeof x;
            }
            x = 8;
            return [inner(), sloppyBlockPlainShadows.arguments[0]];
        }
        function strictTopFnShadows(x) {
            function inner() {
                "use strict";
                function x() {}
                return typeof x;
            }
            x = 8;
            return [inner(), strictTopFnShadows.arguments[0]];
        }
        function blockGenArgumentsNoHoist(x) {
            { function* arguments() {} }
            x = 8;
            return [x, blockGenArgumentsNoHoist.arguments[0]];
        }
        function blockAsyncArgumentsNoHoist(x) {
            { async function arguments() {} }
            x = 8;
            return [x, blockAsyncArgumentsNoHoist.arguments[0]];
        }
        function blockLetBlockedArgumentsNoHoist(x) {
            { let arguments = 1; { function arguments() {} } }
            x = 8;
            return [x, blockLetBlockedArgumentsNoHoist.arguments[0]];
        }
        for (let i = 0; i < 50; i++) {
            pair(strictBlock(1, 2, 3), [8, 1], 'strictBlock');
            pair(strictArrowBlock(1, 2, 3), [8, 1], 'strictArrowBlock');
            pair(strictSwitchBlock(1, 2, 3), [8, 1], 'strictSwitchBlock');
            pair(sloppyBlockGenerator(1, 2, 3), [8, 1], 'sloppyBlockGenerator');
            pair(sloppyBlockAsync(1, 2, 3), [8, 1], 'sloppyBlockAsync');
            pair(sloppyBlockBlockedByLet(1, 2, 3), [8, 1], 'sloppyBlockBlockedByLet');
            pair(sloppySwitchBlockedByGenerator(1, 2, 3), [8, 1], 'sloppySwitchBlockedByGenerator');
            pair(sloppyTryBlockedByGenerator(1, 2, 3), [8, 1], 'sloppyTryBlockedByGenerator');
            pair(classMethodBlock(1, 2, 3), [8, 1], 'classMethodBlock');
            pair(classExprMethodBlock(1, 2, 3), [8, 1], 'classExprMethodBlock');
            pair(classFieldBlock(1, 2, 3), [8, 1], 'classFieldBlock');
            pair(classStaticBlock(1, 2, 3), [1, 1], 'classStaticBlock');
            pair(blockFnArguments(1, 2, 3), [8, 1], 'blockFnArguments');
            pair(sloppyBlockPlainShadows(1, 2, 3), ['function', 8], 'sloppyBlockPlainShadows');
            pair(strictTopFnShadows(1, 2, 3), ['function', 8], 'strictTopFnShadows');
            pair(blockGenArgumentsNoHoist(1, 2, 3), [8, 8], 'blockGenArgumentsNoHoist');
            pair(blockAsyncArgumentsNoHoist(1, 2, 3), [8, 8], 'blockAsyncArgumentsNoHoist');
            pair(blockLetBlockedArgumentsNoHoist(1, 2, 3), [8, 8], 'blockLetBlockedArgumentsNoHoist');
        }

        // Class heritage (`extends ...`) evaluates inside the class's own binding scope:
        // a closure in heritage referencing the class name does NOT capture an outer parameter
        // of the same name, while an anonymous class with the same heritage DOES capture it.
        function classHeritageNamed(x) {
            let read;
            const C = class x extends (read = () => x, Object) {};
            x = 8;
            return [read() === C, classHeritageNamed.arguments[0]];
        }
        function classHeritageAnon(x) {
            let read;
            const C = class extends (read = () => x, Object) {};
            void C;
            x = 8;
            return [read(), classHeritageAnon.arguments[0]];
        }
        function nestedClassHeritageNamed(x) {
            function inner() {
                let read;
                const C = class x extends (read = () => x, Object) {};
                return read() === C;
            }
            x = 8;
            return [inner(), nestedClassHeritageNamed.arguments[0]];
        }
        function nestedClassHeritageAnon(x) {
            function inner() {
                let read;
                const C = class extends (read = () => x, Object) {};
                void C;
                return read();
            }
            x = 8;
            return [inner(), nestedClassHeritageAnon.arguments[0]];
        }
        function blockClassDeclHeritageNamed(x) {
            let read, C;
            { class x extends (read = () => x, Object) {} C = x; }
            x = 8;
            return [read() === C, blockClassDeclHeritageNamed.arguments[0]];
        }
        function nestedClassDeclHeritageNamed(x) {
            function inner() {
                let read;
                { class x extends (read = () => x, Object) {} return read() === x; }
            }
            x = 8;
            return [inner(), nestedClassDeclHeritageNamed.arguments[0]];
        }
        for (let i = 0; i < 50; i++) {
            pair(classHeritageNamed(1), [true, 8], 'classHeritageNamed');
            pair(classHeritageAnon(1), [8, 1], 'classHeritageAnon');
            pair(nestedClassHeritageNamed(1), [true, 8], 'nestedClassHeritageNamed');
            pair(nestedClassHeritageAnon(1), [8, 1], 'nestedClassHeritageAnon');
            pair(blockClassDeclHeritageNamed(1), [true, 8], 'blockClassDeclHeritageNamed');
            pair(nestedClassDeclHeritageNamed(1), [true, 8], 'nestedClassDeclHeritageNamed');
        }

        // Catch parameter initializers run outside the catch body's lexical scope:
        // a closure in a catch pattern default captures the outer `x` even when the catch
        // body declares `let x = 3`, whereas a closure in the catch body or shadowed by a
        // catch parameter reads the local binding instead.
        function catchDefaultOuter(x) {
            let read;
            try { throw {}; }
            catch ({ a = (read = () => x) }) { let x = 3; }
            x = 8;
            return [read(), catchDefaultOuter.arguments[0]];
        }
        function catchBodyLocal(x) {
            let read;
            try { throw {}; }
            catch ({ a }) { let x = 3; read = () => x; }
            x = 8;
            return [read(), catchBodyLocal.arguments[0]];
        }
        function catchDefaultShadowedByParam(x) {
            let read;
            try { throw { x: 4 }; }
            catch ({ x, a = (read = () => x) }) { void x; }
            x = 8;
            return [read(), catchDefaultShadowedByParam.arguments[0]];
        }
        function nestedCatchDefaultOuter(x) {
            function inner() {
                let read;
                try { throw {}; }
                catch ({ a = (read = () => x) }) { let x = 3; }
                return read();
            }
            x = 8;
            return [inner(), nestedCatchDefaultOuter.arguments[0]];
        }
        function nestedCatchBodyLocal(x) {
            function inner() {
                let read;
                try { throw {}; }
                catch ({ a }) { let x = 3; read = () => x; }
                return read();
            }
            x = 8;
            return [inner(), nestedCatchBodyLocal.arguments[0]];
        }
        for (let i = 0; i < 50; i++) {
            pair(catchDefaultOuter(1), [8, 1], 'catchDefaultOuter');
            pair(catchBodyLocal(1), [3, 8], 'catchBodyLocal');
            pair(catchDefaultShadowedByParam(1), [4, 8], 'catchDefaultShadowedByParam');
            pair(nestedCatchDefaultOuter(1), [8, 1], 'nestedCatchDefaultOuter');
            pair(nestedCatchBodyLocal(1), [3, 8], 'nestedCatchBodyLocal');
        }
        "#,
    );
}
