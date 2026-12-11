"use strict";

// Run under Node and the release lumen shell. Warm up the caller as well as
// the loop body so the guarded second-stage inliner can observe its callees.
function measure(name, fn, batches) {
    for (let i = 0; i < 200; i++) fn(1000);
    const samples = [];
    let checksum = 0;
    for (let k = 0; k < 7; k++) {
        const start = Date.now();
        for (let j = 0; j < 20 * batches; j++) checksum += fn(50000 + (j & 1));
        samples.push(Date.now() - start);
    }
    samples.sort((a, b) => a - b);
    console.log(name + " " + (samples[3] / batches) + " ms per million, checksum " + checksum);
}

function increment(x) { return x + 1; }
function calls(n) {
    let s = 0;
    for (let i = 0; i < n; i++) s = increment(s);
    return s;
}
function roots(n) {
    let s = 0;
    for (let i = 0; i < n; i++) s += Math.sqrt(i);
    return s;
}
function fields(n) {
    const o = { x: 0 };
    for (let i = 0; i < n; i++) o.x = o.x + i;
    return o.x;
}
function integers(n) {
    let s = 0;
    for (let i = 0; i < n; i++) s = (s << 1) ^ i;
    return s;
}
measure("user calls", calls, 1);
measure("sqrt", roots, 1);
measure("field updates", fields, 1);
measure("integer shifts", integers, 20);
