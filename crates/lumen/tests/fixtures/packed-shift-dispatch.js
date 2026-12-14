function check(ok) { if (!ok) throw new Error('check failed'); }
function typeError(f) {
    try { f(); } catch (e) { check(e instanceof TypeError); return; }
    throw new Error('expected TypeError');
}

function invoke(f, v) { return f(v); }
function make(C, v) { return new C(v); }
function Box(v) { this.value = v; }
function id(v) { return v; }
const token = {};
let calls = 0;
const wrapped = Proxy.revocable(Box, {
    apply(target, receiver, args) { ++calls; return args[0]; },
    construct(target, args, nt) {
        check(nt === wrapped.proxy);
        ++calls;
        return { proxy: args[0] };
    }
});
for (let i = 0; i < 150; ++i) {
    check(invoke(id, token) === token);
    check(invoke(Math.abs, -i) === i);
    check(make(Box, token).value === token);
    check(make(Array, i).length === i);
}
check(invoke(wrapped.proxy, token) === token);
check(make(wrapped.proxy, token).proxy === token);
wrapped.revoke();
typeError(() => invoke(wrapped.proxy, token));
typeError(() => make(wrapped.proxy, token));
check(calls === 2 && invoke(id, token) === token);
const throwing = new Proxy(Math.abs, { apply() { throw token; } });
try { invoke(throwing, 1); throw 0; } catch (e) { check(e === token); }
let gets = 0;
const arg = new Proxy({}, { get(t, k) { ++gets; return k === 'valueOf' ? () => -7 : undefined; } });
check(invoke(Math.abs, arg) === 7 && gets === 2);

function take(a) { return a.shift(); }
function literal() { return ['a', 'b', 'c']; }
for (let i = 0; i < 150; ++i) {
    const a = literal(), b = literal();
    check(take(a) === 'a' && a.join() === 'b,c' && b.join() === 'a,b,c');
}
const q = [token];
for (let i = 0; i < 50; ++i) q.push({i});
const alias = q;
check(take(q) === token);
for (let i = 0; i < 50; ++i) check(take(alias).i === i);
check(q.length === 0 && take(q) === undefined);
const hole = ['x', , 'z'];
Object.setPrototypeOf(hole, {1: token, shift: Array.prototype.shift});
check(take(hole) === 'x' && hole[0] === token && hole[1] === 'z');
const acc = [token, 'b', 'c'];
Object.defineProperty(acc, 1, {get() { throw token; }});
try { take(acc); throw 0; } catch (e) { check(e === token && acc[0] === token); }
const locked = ['x', 'y', 'z'];
Object.defineProperty(locked, 1, {writable: false});
typeError(() => take(locked));
check(locked.join() === 'y,y,z');
const fixed = ['x', 'y'];
Object.defineProperty(fixed, 'length', {writable: false});
typeError(() => take(fixed));
check(fixed.length === 2 && fixed[0] === 'y' && !(1 in fixed));
const hidden = ['x', 'y'];
Object.defineProperty(hidden, 0, {enumerable: false});
check(take(hidden) === 'x' && Object.keys(hidden).length === 0);
const sealed = Object.seal(['a', 'b']);
typeError(() => take(sealed));
check(sealed.join() === 'b,b');
const trace = [];
const proxy = new Proxy(['x','y'], {
    has(t,k) { trace.push('has'+k); return k in t; },
    deleteProperty(t,k) { trace.push('del'+k); return delete t[k]; }
});
check(take(proxy) === 'x' && trace.join() === 'has1,del1');

function copy(a, start, end) { return a.slice(start, end); }
const list = [token, {}, {}, {}];
for (let i = 0; i < 150; ++i) {
    const c = copy(list, -4, 2);
    check(c !== list && c.length === 2 && c[0] === token && c[1] === list[1]);
    c[0] = null;
    check(list[0] === token);
}
const log = [];
const src = ['a', 'b', 'c'];
src.constructor = { get [Symbol.species]() {
    log.push('species');
    Object.defineProperty(src, 1, { get() { log.push('get'); return token; } });
    return null;
} };
const copied = copy(src, { valueOf() { log.push('start'); delete src[2]; return 0; } }, 3);
check(log.join() === 'start,species,get' && copied[1] === token && !(2 in copied));
const special = ['s', token];
const dest = {};
special.constructor = { [Symbol.species]: function(n) { check(n === 2); return dest; } };
check(copy(special, 0, 2) === dest && dest[1] === token && dest.length === 2);
const rev = Proxy.revocable(list, {});
typeError(() => copy(rev.proxy, {valueOf() { rev.revoke(); return 0; }}, 2));
const numbers = [];
for (let i = 0; i < 80; ++i) numbers.push(i);
const range = copy(numbers, 7, -2);
check(range.length === 71 && range[0] === 7 && range[70] === 77);
delete numbers[12];
const sparse = copy(numbers, 7, 16);
check(!(5 in sparse) && sparse[6] === 13);
'passed'
