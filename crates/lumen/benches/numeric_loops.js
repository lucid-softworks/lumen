"use strict";

// cargo build --release -p lumen --bin lumen
// target/release/lumen crates/lumen/benches/numeric_loops.js
// node crates/lumen/benches/numeric_loops.js
//
// Warm each function before timing, then report the median of seven batches
// of 10,000,050 iterations each. Compare checksums before comparing times.
function sum(n) {
    let s = 0;
    for (let i = 0; i < n; i++) s += i;
    return s;
}

function polynomial(n) {
    let s = 0;
    for (let i = 0; i < n; i++) s += i * i * 0.5 - i;
    return s;
}

function mixed(n) {
    let s = 0;
    for (let i = 0; i < n; i++) {
        s += i * 2 - 1;
        s ^= i & 7;
    }
    return s;
}

function measure(name, fn) {
    for (let i = 0; i < 30; i++) fn(100000);
    const times = [];
    let checksum = 0;
    for (let sample = 0; sample < 7; sample++) {
        const start = Date.now();
        for (let i = 0; i < 100; i++) checksum += fn(100000 + (i & 1));
        times.push(Date.now() - start);
    }
    times.sort((a, b) => a - b);
    console.log(name + " " + times[3] + " ms, checksum " + checksum);
}

measure("sum", sum);
measure("polynomial", polynomial);
measure("mixed", mixed);
