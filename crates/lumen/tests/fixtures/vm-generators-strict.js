// Strictness across generator resumes on the bytecode VM. A generator keeps its own mode on
// every resume, and the caller's mode is restored on suspension, completion and throw.
// Expected values match Node.js.
const r = [];
function* strictGen(o) { "use strict"; yield 1; o.x = 1; yield 2; }
function* sloppyGen(o) { yield 1; o.x = 1; yield 2; }
const frozen = () => Object.freeze({});
// A strict generator resumed from sloppy code still throws on a failed write.
{ const it = strictGen(frozen()); it.next(); try { it.next(); r.push("strict-from-sloppy: no-throw"); } catch (e) { r.push("strict-from-sloppy: " + e.constructor.name); } }
// A sloppy generator resumed from strict code still ignores it.
r.push("sloppy-from-strict: " + (function () { "use strict"; const it = sloppyGen(frozen()); it.next(); return it.next().value; })());
// The sloppy caller is sloppy again after a strict generator suspends...
{ const it = strictGen({}); it.next(); it.next(); const o = frozen(); o.y = 1; r.push("caller-after-suspend: sloppy"); }
// ...after it completes...
{ const it = strictGen({}); while (!it.next().done); const o = frozen(); o.y = 1; r.push("caller-after-done: sloppy"); }
// ...and after it throws.
{ const it = strictGen(frozen()); it.next(); try { it.next(); } catch (e) {} const o = frozen(); o.y = 1; r.push("caller-after-throw: sloppy"); }
// A strict caller stays strict after resuming a sloppy generator.
r.push("strict-caller-after-sloppy: " + (function () { "use strict"; const it = sloppyGen({}); it.next(); it.next(); try { frozen().y = 1; return "no-throw"; } catch (e) { return e.constructor.name; } })());
const expected = [
  "strict-from-sloppy: TypeError",
  "sloppy-from-strict: 2",
  "caller-after-suspend: sloppy",
  "caller-after-done: sloppy",
  "caller-after-throw: sloppy",
  "strict-caller-after-sloppy: TypeError",
];
if (r.join("\n") !== expected.join("\n")) throw new Error(r.join(" | "));
"passed"
