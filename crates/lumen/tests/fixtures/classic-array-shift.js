// Array.prototype.shift on arrays built by push/fill/Array.from (classic element storage)
// and the shapes that must keep the generic path. Expected lines were recorded from Node.js.
const out = [];
const log = (...a) => out.push(a.map((x) => (typeof x === "object" ? JSON.stringify(x) : String(x))).join(" "));
function tryit(name, f) { try { log(name, f()); } catch (e) { log(name, "THREW", e && e.constructor && e.constructor.name); } }
const pushed = (n) => { const a = []; for (let i = 0; i < n; i++) a.push(i); return a; };
tryit("queue", () => { const q = pushed(50); let s = 0; for (let i = 0; i < 500; i++) { q.push(i); s += q.shift(); if (q.length > 60) q.pop(); } return [s, q.length, q[0], q[q.length - 1]]; });
tryit("drain", () => { const q = pushed(300); const r = []; while (q.length) r.push(q.shift()); return [r.length, r[0], r[299], q.length]; });
tryit("fill", () => { const a = new Array(5).fill(7); return [a.shift(), a.length, a]; });
tryit("from", () => { const a = Array.from({ length: 4 }, (_, i) => i * 2); return [a.shift(), a]; });
tryit("literal-plus-push", () => { const a = [1, 2, 3]; a.push(4); return [a.shift(), a]; });
tryit("mixed-values", () => { const a = []; a.push("s", { k: 1 }, null, undefined, 2.5); return [a.shift(), a.shift(), a]; });
tryit("hole", () => { const a = pushed(4); delete a[1]; return [a.shift(), a.length, 0 in a, a]; });
tryit("hole-proto-getter", () => { const a = pushed(3); delete a[1]; Object.defineProperty(Array.prototype, 1, { get() { return "P"; }, configurable: true }); try { return [a.shift(), a]; } finally { delete Array.prototype[1]; } });
tryit("frozen", () => { const a = Object.freeze(pushed(3)); return a.shift(); });
tryit("sealed", () => { const a = Object.seal(pushed(3)); return a.shift(); });
tryit("nonwritable-length", () => { const a = pushed(3); Object.defineProperty(a, "length", { writable: false }); return a.shift(); });
tryit("readonly-elem", () => { const a = pushed(3); Object.defineProperty(a, 1, { writable: false }); return a.shift(); });
tryit("accessor-elem", () => { const a = pushed(3); let reads = 0; Object.defineProperty(a, 2, { get() { reads++; return 9; }, set(v) { log("set2", v); }, configurable: true, enumerable: true }); return [a.shift(), reads, a.length, a[1]]; });
tryit("named-props", () => { const a = pushed(3); a.tag = "x"; return [a.shift(), a, a.tag, Object.keys(a)]; });
tryit("subclass", () => { class Q extends Array {} const q = new Q(); q.push(1, 2, 3); return [q.shift(), q.length, q instanceof Q]; });
tryit("proxy", () => { const p = new Proxy(pushed(3), {}); return [Array.prototype.shift.call(p), p.length]; });
tryit("array-like", () => { const o = { length: 2, 0: "a", 1: "b" }; return [Array.prototype.shift.call(o), o]; });
tryit("empty", () => { const a = []; a.push(1); a.pop(); return [a.shift(), a.length]; });
tryit("then-unshift", () => { const a = pushed(3); a.shift(); a.unshift(-1); a.push(9); return [a, a.indexOf(9)]; });
tryit("keys-after", () => { const a = pushed(3); a.shift(); return [Object.keys(a), JSON.stringify(Object.getOwnPropertyDescriptor(a, 0))]; });
for (let k = 0; k < 3; k++) tryit("hot-" + k, () => { const q = []; let s = 0; for (let i = 0; i < 2000; i++) { q.push(i); q.push(-i); s += q.shift(); } return [s, q.length]; });
const expected = [
 "queue [102250,50,450,499]",
 "drain [300,0,299,0]",
 "fill [7,4,[7,7,7,7]]",
 "from [0,[2,4,6]]",
 "literal-plus-push [1,[2,3,4]]",
 "mixed-values [\"s\",{\"k\":1},[null,null,2.5]]",
 "hole [0,3,false,[null,2,3]]",
 "hole-proto-getter THREW TypeError",
 "frozen THREW TypeError",
 "sealed THREW TypeError",
 "nonwritable-length THREW TypeError",
 "readonly-elem THREW TypeError",
 "accessor-elem [0,1,2,9]",
 "named-props [0,[1,2],\"x\",[\"0\",\"1\",\"tag\"]]",
 "subclass [1,2,true]",
 "proxy [0,2]",
 "array-like [\"a\",{\"0\":\"b\",\"length\":1}]",
 "empty [null,0]",
 "then-unshift [[-1,1,2,9],3]",
 "keys-after [[\"0\",\"1\"],\"{\\\"value\\\":1,\\\"writable\\\":true,\\\"enumerable\\\":true,\\\"configurable\\\":true}\"]",
 "hot-0 [0,2000]",
 "hot-1 [0,2000]",
 "hot-2 [0,2000]"
];
if (out.length !== expected.length) throw new Error("length " + out.length + " !== " + expected.length);
for (let n = 0; n < expected.length; n++) if (out[n] !== expected[n]) throw new Error("line " + n + ": " + out[n] + " !== " + expected[n]);
"passed"
