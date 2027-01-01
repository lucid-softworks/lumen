// Every way to resume a `yield*`. Node recorded the expected lines.
const log = [];
const show = (r) => (r && typeof r === "object" && "done" in r ? `{${String(r.value)},${r.done}}` : String(r));
const inner = (extra = {}) => ({
  [Symbol.iterator]() {
    let n = 0;
    return { next(v) { log.push("next " + v); return n++ < 2 ? { value: "v" + n, done: false } : { value: "end", done: true }; }, ...extra };
  },
});
function* values() { const a = yield 1; log.push("sent " + a); return "result"; }
function* wrap(it) { const r = yield* it; log.push("got " + r); yield "after"; return "done"; }
function* guarded(it) { try { return yield* it; } catch (e) { log.push("caught " + (e && e.name || e)); yield "recovered"; return "r"; } }
function* catches() { try { yield "a"; } catch (e) { log.push("inner " + e); yield "b"; } return "c"; }
const recursive = function* (n) { if (n > 0) { yield n; yield* recursive(n - 1); } };
const steps = (g, ...ops) => ops.map(([op, v]) => { try { return show(g[op](v)); } catch (e) { return "threw " + (e && e.name || e); } }).join(" ");
const n = ["next"];
const cases = {
  values: () => steps(wrap(values()), ["next", "x"], ["next", "y"], n, n, n),
  plainIterator: () => steps(wrap(inner()), ["next", "x"], ["next", "y"], ["next", "z"], n, n),
  array: () => steps(wrap(["p", "q"]), n, n, n, n),
  string: () => steps(wrap("h\u{1F600}"), n, n, n, n),
  throwCaughtInside: () => steps(wrap(catches()), n, ["throw", "T"], n, n, n),
  throwEscapes: () => steps(wrap(values()), n, ["throw", "T"], n),
  throwReachesOuterTry: () => steps(guarded(values()), n, ["throw", "T"], n, n),
  throwWithoutMethod: () => steps(guarded(inner({ return() { log.push("return"); return {}; } })), n, ["throw", "T"], n),
  throwMethodNotCallable: () => steps(guarded(inner({ throw: 1 })), n, ["throw", "T"], n),
  returnForwards: () => steps(wrap(inner({ return(v) { log.push("return " + v); return { value: v + "!", done: true }; } })), n, ["return", "R"], n),
  returnRefused: () => steps(wrap(inner({ return(v) { return { value: "no", done: false }; } })), n, ["return", "R"], n, n, n),
  returnWithoutMethod: () => steps(wrap(inner()), n, ["return", "R"], n),
  returnBadResult: () => steps(guarded(inner({ return: () => 1 })), n, ["return", "R"], n),
  returnBeforeStart: () => steps(wrap(inner()), ["return", "R"], n),
  nextBadResult: () => steps(guarded({ [Symbol.iterator]: () => ({ next: () => 1 }) }), n, n),
  notIterable: () => steps(guarded(5), n, n),
  doneGetterThrows: () => steps(guarded({ [Symbol.iterator]: () => ({ next: () => ({ get done() { throw "done"; } }) }) }), n, n),
  resultPassesUnread: () => {
    const result = { done: false, get value() { log.push("read"); return 1; } };
    const g = wrap({ [Symbol.iterator]: () => ({ next: () => result }) });
    return (g.next() === result) + " " + log.length;
  },
  nested: () => [...recursive(4)].join(),
  inExpression: () => { const g = (function* () { return [1, yield* values(), 2].join() + (yield* values()); })(); return steps(g, n, n, n); },
  effectStyle: () => {
    // A single-shot iterator that yields its owner and returns the value sent back.
    class One { constructor(v) { this.v = v; } [Symbol.iterator]() { let called = false; return { next: (a) => called ? { value: a, done: true } : ((called = true), { value: this, done: false }) }; } }
    const g = (function* () { let s = 0; for (let i = 0; i < 5; i++) s += yield* new One(i); return s; })();
    let r = g.next(); while (!r.done) r = g.next(r.value.v * 2); return r.value;
  },
};
const out = [];
for (const name of Object.keys(cases)) {
  let first;
  for (let round = 0; round < 20; round++) {
    log.length = 0;
    const line = name + ": " + cases[name]() + " | " + log.join(", ");
    if (round === 0) out.push((first = line));
    else if (line !== first) out.push("round " + round + " " + line);
  }
}
const expected = `
values: {1,false} {after,false} {done,true} {undefined,true} {undefined,true} | sent y, got result
plainIterator: {v1,false} {v2,false} {after,false} {done,true} {undefined,true} | next undefined, next y, next z, got end
array: {p,false} {q,false} {after,false} {done,true} | got undefined
string: {h,false} {😀,false} {after,false} {done,true} | got undefined
throwCaughtInside: {a,false} {b,false} {after,false} {done,true} {undefined,true} | inner T, got c
throwEscapes: {1,false} threw T {undefined,true} | 
throwReachesOuterTry: {1,false} {recovered,false} {r,true} {undefined,true} | caught T
throwWithoutMethod: {v1,false} {recovered,false} {r,true} | next undefined, return, caught TypeError
throwMethodNotCallable: {v1,false} {recovered,false} {r,true} | next undefined, caught TypeError
returnForwards: {v1,false} {R!,true} {undefined,true} | next undefined, return R
returnRefused: {v1,false} {no,false} {v2,false} {after,false} {done,true} | next undefined, next undefined, next undefined, got end
returnWithoutMethod: {v1,false} {R,true} {undefined,true} | next undefined
returnBadResult: {v1,false} {recovered,false} {r,true} | next undefined, caught TypeError
returnBeforeStart: {R,true} {undefined,true} | 
nextBadResult: {recovered,false} {r,true} | caught TypeError
notIterable: {recovered,false} {r,true} | caught TypeError
doneGetterThrows: {recovered,false} {r,true} | caught done
resultPassesUnread: true 0 | 
nested: 4,3,2,1 | 
inExpression: {1,false} {1,false} {1,result,2result,true} | sent undefined, sent undefined
effectStyle: 20 | 
`;
out.join("\n") + "\n" === expected.slice(1) ? "passed" : "got\n" + out.join("\n");
