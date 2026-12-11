"use strict";

// Run the release lumen shell with its default call threshold (8). Construct
// independent bodies before timing so the ninth pass measures the transition
// to compiled execution, including any bytecode run while native code is pending.
const functions = [];
const body = "s+=n;".repeat(64);
for (let i = 0; i < 400; i++) {
    functions.push(Function("n", "let s=" + i + ";" + body + "return s;"));
}

function batch() {
    let total = 0;
    for (let i = 0; i < functions.length; i++) total += functions[i](5);
    if (total !== 207800) throw new Error("incorrect batch result");
}

for (let i = 0; i < 8; i++) batch();
const start = Date.now();
batch();
const transition = Date.now() - start;
for (let i = 0; i < 5; i++) batch();
const warm = Date.now();
for (let i = 0; i < 10; i++) batch();
console.log("tier-up " + transition + " ms, warm " + (Date.now() - warm) / 10 + " ms per batch");
