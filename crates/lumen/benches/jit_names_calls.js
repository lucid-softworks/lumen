"use strict";

// Run with the release Lumen shell or Node. Use long inner loops to isolate
// call-site caching before the caller's second-stage inline pass.
var scale = 3;
let offset = 7;
function add(a, b, c) { return a + b + c; }
function plus(x) { return this.value + x; }
function globals(n) {
    let total = 0;
    for (let i = 0; i < n; i++) total += scale * i + offset;
    return total;
}
function direct(n) {
    let total = 0;
    for (let i = 0; i < n; i++) total += add(i, 2, 3);
    return total;
}
function method(n) {
    const obj = { value: 1, plus };
    let total = 0;
    for (let i = 0; i < n; i++) total += obj.plus(i);
    return total;
}
function measure(name, fn) {
    for (let i = 0; i < 15; i++) fn(10000);
    const times = [];
    let checksum = 0;
    for (let i = 0; i < 7; i++) {
        const start = Date.now();
        checksum += fn(2000000 + (i & 1));
        times.push(Date.now() - start);
    }
    times.sort((a, b) => a - b);
    console.log(name + " " + times[3] + " ms, checksum " + checksum);
}
measure("globals", globals);
measure("direct", direct);
measure("method", method);
