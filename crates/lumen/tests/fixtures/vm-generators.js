// Sync generators on the bytecode VM: next/return/throw protocol, state errors, scoping,
// for-of iterator closing, call-time parameter binding, and the forms that keep the
// coroutine fallback (yield*, finally, parameter expressions). Expected lines were
// recorded from Node.js.
const out = [];
const log = (...a) => out.push(a.map((x) => (typeof x === "object" ? JSON.stringify(x) : String(x))).join(" "));
function tryit(name, f) { try { log(name, f()); } catch (e) { log(name, "THREW", e && e.constructor && e.constructor.name, e && e.message); } }

function* basic() { const a = yield 1; log("got", a); const b = yield a + 1; log("got", b); return a + b; }
tryit("basic", () => { const g = basic(); return [g.next("ignored"), g.next(10), g.next(20), g.next(30)]; });

function* withCatch() { try { yield 1; yield 2; } catch (e) { log("caught", e); yield 99; } yield 3; }
tryit("throw-into", () => { const g = withCatch(); return [g.next(), g.throw("boom"), g.next(), g.next()]; });
tryit("throw-before-start", () => { const g = withCatch(); try { g.throw("early"); } catch (e) { log("early-out", e); } return g.next(); });
tryit("return-mid", () => { const g = basic(); g.next(); return [g.return(42), g.next()]; });
tryit("return-before-start", () => { const g = basic(); return [g.return(7), g.next()]; });
tryit("throw-uncaught", () => { const g = basic(); g.next(); try { g.throw(new TypeError("x")); } catch (e) { log("propagated", e.message); } return g.next(); });

class Bag { constructor() { this.items = [3, 1, 2]; } *[Symbol.iterator]() { for (const x of this.items) yield x * 10; } }
tryit("class-iter", () => [...new Bag()]);
tryit("destructure", () => { const [a, , c, ...rest] = (function* () { yield 1; yield 2; yield 3; yield 4; yield 5; })(); return [a, c, rest]; });

let cleaned = 0;
function* counter() { let i = 0; while (true) yield i++; }
tryit("early-break", () => { let s = 0; for (const v of counter()) { if (v > 5) break; s += v; } return s; });

function* closures() { const fs = []; for (const k of [1, 2, 3]) { fs.push(() => k * 2); yield fs.length; } yield fs.map((f) => f()); }
tryit("closures", () => [...closures()]);

function* args(a, b) { yield a; yield b; yield arguments.length; }
tryit("args", () => [...args(1, 2, 3)]);
function* defaults(a, b = a * 2) { yield a; yield b; }
tryit("defaults", () => [...defaults(5)]);
function* delegating() { yield 0; yield* [1, 2]; yield* basic(); }
tryit("delegate", () => { const g = delegating(); const r = []; let x; while (!(x = g.next(5)).done) r.push(x.value); r.push(x.value); return r; });
function* finallyGen() { try { yield 1; yield 2; } finally { log("finally ran"); } }
tryit("finally-return", () => { const g = finallyGen(); g.next(); return [g.return(9), g.next()]; });

function* reentrant() { const self = yield; try { self.next(); } catch (e) { log("reentrant", e.constructor.name); } yield 1; }
tryit("reentrant", () => { const g = reentrant(); g.next(); return g.next(g); });

const obj = { base: 100, *gen() { yield this.base; yield this.base + 1; } };
tryit("this-method", () => [...obj.gen()]);
tryit("this-call", () => { const g = obj.gen.call({ base: 7 }); return [...g]; });

function* nested() { function* inner(n) { for (let i = 0; i < n; i++) yield i; } for (const x of inner(3)) yield x + 100; }
tryit("nested", () => [...nested()]);
function* exprYield() { const r = (yield 1) + (yield 2) * 2; yield r; }
tryit("expr-yield", () => { const g = exprYield(); return [g.next(), g.next(3), g.next(4), g.next()]; });
function* bareYield() { const x = yield; yield x; }
tryit("bare-yield", () => { const g = bareYield(); return [g.next(), g.next("v"), g.next()]; });
tryit("proto", () => { const g = basic(); return [Object.getPrototypeOf(g) === basic.prototype, typeof g.next, g[Symbol.iterator]() === g, String(g)]; });
function* loopLabel() { outer: for (let i = 0; i < 3; i++) { for (let j = 0; j < 3; j++) { if (j === 1) continue outer; yield [i, j]; } } }
tryit("labels", () => [...loopLabel()]);
function* tryCatchYield() { for (let i = 0; i < 3; i++) { try { if (i === 1) throw new Error("e" + i); yield i; } catch (e) { yield e.message; } } }
tryit("try-in-loop", () => [...tryCatchYield()]);
tryit("spread-in-call", () => Math.max(...(function* () { yield 3; yield 9; yield 4; })()));
tryit("array-from", () => Array.from((function* () { yield "a"; yield "b"; })(), (x) => x.toUpperCase()));
function* scopeLet() { let x = 1; { let x = 2; yield x; } yield x; }
tryit("block-scope", () => [...scopeLet()]);
tryit("gen-in-gen-done", () => { const g = basic(); g.next(); g.next(1); g.next(2); return [g.next(), g.return(5), g.next()]; });
function* throwsLater() { yield 1; throw new RangeError("late"); }
tryit("throws-later", () => { const g = throwsLater(); g.next(); try { g.next(); } catch (e) { log("late", e.constructor.name); } return g.next(); });
for (let k = 0; k < 3; k++) tryit("hot-" + k, () => { let s = 0; for (const v of counter()) { if (v > 1000) break; s += v; } return s; });


// Review regressions: an active for-of iterator must be closed when the generator returns.
const closer = (c) => ({ [Symbol.iterator]() { return this; }, next() { return { value: 1, done: false }; }, return() { c.n++; return {}; } });
tryit("forof-return-closes", () => { const c = { n: 0 }; function* g() { for (const x of closer(c)) yield x; } const it = g(); it.next(); return [it.return(42), c.n]; });
tryit("forof-consumer-break-closes", () => { const c = { n: 0 }; function* g() { for (const x of closer(c)) yield x; } for (const v of g()) break; return c.n; });
tryit("forof-nested-loop-closes", () => { const c = { n: 0 }; function* g() { for (const x of closer(c)) { for (let i = 0; i < 2; i++) yield i; } } const it = g(); it.next(); it.return(); return c.n; });
tryit("forof-close-error", () => { const bad = { [Symbol.iterator]() { return this; }, next() { return { value: 1, done: false }; }, return() { throw new RangeError("close"); } }; function* g() { for (const x of bad) yield x; } const it = g(); it.next(); return it.return(1); });
tryit("forof-throw-closes", () => { const c = { n: 0 }; function* g() { for (const x of closer(c)) yield x; } const it = g(); it.next(); try { it.throw(new Error("x")); } catch (e) {} return c.n; });
// Review regressions: parameters are bound once, when the generator is called.
tryit("object-param-read-once", () => { let reads = 0; function* g({ x }) { yield x; } const it = g({ get x() { return ++reads; } }); return [reads, it.next().value, reads]; });
tryit("array-param-iterated-once", () => { let steps = 0; const src = { [Symbol.iterator]() { let i = 0; return { next() { steps++; return { value: i++, done: i > 3 }; } }; } }; function* g([a, b]) { yield a + b; } const it = g(src); const before = steps; return [before, it.next().value, steps]; });
tryit("object-param-throws-at-call", () => { function* g({ x }) { yield x; } try { g(null); return "no-throw"; } catch (e) { return e.constructor.name; } });
tryit("rest-param", () => { function* g(a, ...r) { yield r.length; yield a; } return [...g(1, 2, 3)]; });
const expected = [
 "got 10",
 "got 20",
 "basic [{\"value\":1,\"done\":false},{\"value\":11,\"done\":false},{\"value\":30,\"done\":true},{\"done\":true}]",
 "caught boom",
 "throw-into [{\"value\":1,\"done\":false},{\"value\":99,\"done\":false},{\"value\":3,\"done\":false},{\"done\":true}]",
 "early-out early",
 "throw-before-start {\"done\":true}",
 "return-mid [{\"value\":42,\"done\":true},{\"done\":true}]",
 "return-before-start [{\"value\":7,\"done\":true},{\"done\":true}]",
 "propagated x",
 "throw-uncaught {\"done\":true}",
 "class-iter [30,10,20]",
 "destructure [1,3,[4,5]]",
 "early-break 15",
 "closures [1,2,3,[2,4,6]]",
 "args [1,2,3]",
 "defaults [5,10]",
 "got 5",
 "got 5",
 "delegate [0,1,2,1,6,null]",
 "finally ran",
 "finally-return [{\"value\":9,\"done\":true},{\"done\":true}]",
 "reentrant TypeError",
 "reentrant {\"value\":1,\"done\":false}",
 "this-method [100,101]",
 "this-call [7,8]",
 "nested [100,101,102]",
 "expr-yield [{\"value\":1,\"done\":false},{\"value\":2,\"done\":false},{\"value\":11,\"done\":false},{\"done\":true}]",
 "bare-yield [{\"done\":false},{\"value\":\"v\",\"done\":false},{\"done\":true}]",
 "proto [true,\"function\",true,\"[object Generator]\"]",
 "labels [[0,0],[1,0],[2,0]]",
 "try-in-loop [0,\"e1\",2]",
 "spread-in-call 9",
 "array-from [\"A\",\"B\"]",
 "block-scope [2,1]",
 "got 1",
 "got 2",
 "gen-in-gen-done [{\"done\":true},{\"value\":5,\"done\":true},{\"done\":true}]",
 "late RangeError",
 "throws-later {\"done\":true}",
 "hot-0 500500",
 "hot-1 500500",
 "hot-2 500500",
 "forof-return-closes [{\"value\":42,\"done\":true},1]",
 "forof-consumer-break-closes 1",
 "forof-nested-loop-closes 1",
 "forof-close-error THREW RangeError close",
 "forof-throw-closes 1",
 "object-param-read-once [1,1,1]",
 "array-param-iterated-once [2,1,2]",
 "object-param-throws-at-call TypeError",
 "rest-param [2,1]"
];
if (out.length !== expected.length) throw new Error("length " + out.length + " !== " + expected.length);
for (let n = 0; n < expected.length; n++) if (out[n] !== expected[n]) throw new Error("line " + n + ": " + out[n] + " !== " + expected[n]);
"passed"
