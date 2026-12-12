"use strict";

// Warm the outer functions through compiled calls so the same code measures
// both the initial function entry and Lumen's second-stage inline decisions.
function lengthSquared(x, y) {
    const point = { x: x, y: y };
    return point.x * point.x + point.y * point.y;
}
function polynomial(x, y) {
    return (x + y) * (x + y) - x * y;
}
function dot(v) {
    return this.x * v.x + this.y * v.y + v.x;
}
function points(n) {
    let sum = 0;
    for (let i = 0; i < n; i++) sum += lengthSquared(i & 255, 2);
    return sum;
}
function arithmetic(n) {
    let sum = 0;
    for (let i = 0; i < n; i++) sum += polynomial(i & 255, 3);
    return sum;
}
function fields(n) {
    const a = { x: 2, y: 3, dot: dot };
    const b = { x: 5, y: 6 };
    let sum = 0;
    for (let i = 0; i < n; i++) sum += a.dot(b);
    return sum;
}
function measure(fn) {
    for (let i = 0; i < 200; i++) fn(50);
    const times = [];
    let checksum = 0;
    for (let i = 0; i < 7; i++) {
        const start = Date.now();
        checksum += fn(1000000 + i);
        times.push(Date.now() - start);
    }
    times.sort((a, b) => a - b);
    console.log(fn.name + " " + times[3] + " ms, checksum " + checksum);
}
measure(points);
measure(arithmetic);
measure(fields);
