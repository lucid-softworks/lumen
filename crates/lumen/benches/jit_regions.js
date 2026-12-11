"use strict";

// Keep the caller below its inlining threshold while the callee warms up.
function branch(x) {
    if (x & 1) return x + 3;
    return x - 1;
}
function calls(n) {
    let sum = 0;
    for (let i = 0; i < n; i++) sum += branch(i);
    return sum;
}
function fields(n) {
    const o = { step: 3 };
    let sum = 0;
    for (let i = 0; i < n; i++) sum += o.step;
    return sum;
}
function chained(n) {
    const o = { child: { value: 7 } };
    let sum = 0;
    for (let i = 0; i < n; i++) sum += o.child.value;
    return sum;
}
function allocate(n) {
    let sum = 0;
    for (let i = 0; i < n; i++) {
        const pair = [{ x: i }, { x: i + 1 }];
        sum += pair[0].x + pair[1].x;
    }
    return sum;
}
const strings = ["abc", "ab", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaab"];
function patterns(n) {
    let first = 0, last = 2;
    for (let i = 0; i < n; i++) {
        /^ab/.exec(strings[first]);
        /ab$/.exec(strings[last]);
    }
    return RegExp.lastMatch;
}
function measure(name, fn, count) {
    for (let k = 0; k < 15; k++) fn(1000);
    const times = [];
    let result;
    for (let k = 0; k < 7; k++) {
        const start = Date.now();
        result = fn(count);
        times.push(Date.now() - start);
    }
    times.sort((a,b) => a - b);
    console.log(name + " " + times[3] + " ms, result " + result);
}
measure("calls", calls, 1000000);
measure("fields", fields, 5000000);
measure("chained", chained, 2000000);
measure("allocate", allocate, 100000);
measure("patterns", patterns, 50000);

function Point(x) { this.x = x; }
function predicates(n) {
    const p = new Point(1);
    const values = [p, null, new Point(2), undefined];
    let count = 0;
    for (let i = 0; i < n; i++) {
        const x = values[i & 3];
        if (x !== null && x instanceof Point && x !== p) count++;
    }
    return count;
}
function arrayReads(n) {
    const a = [{ x: 1 }, { x: 2 }, { x: 3 }, { x: 4 }];
    let total = 0;
    for (let i = 0; i < n; i++) total += a[i & 3].x;
    return total;
}
measure("predicates", predicates, 1000000);
measure("arrayReads", arrayReads, 1000000);
