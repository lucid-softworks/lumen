"use strict";

// Keep the arrays alive across calls and include the written elements in the checksum.
const n = 8192;
const a = [], b = [];
for (let i = 0; i < n; i++) {
    a.push(i % 17);
    b.push(i % 31);
}
function dot(x, y) {
    let s = 0;
    for (let i = 0; i < x.length; i++) s += x[i] * y[i];
    return s;
}
function stencil(x, y, end) {
    for (let i = 1; i < end; i++) {
        x[i] = (y[i - 1] + 2 * y[i] + y[i + 1]) * 0.25;
    }
    return x[4000];
}
let counter = 0;
function updates(x, y, end) {
    for (let i = 0; i < end; i++) counter++;
    return counter;
}
function measure(name, fn) {
    for (let i = 0; i < 100; i++) fn(a, b, n - 1);
    const times = [];
    let checksum = 0;
    for (let rep = 0; rep < 5; rep++) {
        const start = Date.now();
        for (let i = 0; i < 512; i++) checksum += fn(a, b, n - 1);
        times.push(Date.now() - start);
        checksum += dot(a, b);
    }
    times.sort((x, y) => x - y);
    console.log(name + " " + times[2] + " ms, checksum " + checksum);
}
measure("dot", dot);
measure("stencil", stencil);
measure("updates", updates);
