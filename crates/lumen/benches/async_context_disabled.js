"use strict";

// Promise and async workloads with no context or lifecycle hooks installed. Each case reports
// the median of seven timed runs after one warm-up run.
const RUNS = 7;
const now = globalThis.performance ? performance.now.bind(performance) : Date.now;

function median(values) {
    const sorted = values.slice().sort((a, b) => a - b);
    return sorted[sorted.length >> 1];
}

async function measure(name, body) {
    await body();
    const times = [];
    let checksum = 0;
    for (let run = 0; run < RUNS; run++) {
        const start = now();
        checksum = await body();
        times.push(now() - start);
    }
    console.log(name + " " + median(times).toFixed(3) + " ms (checksum " + checksum + ")");
}

async function thenChain() {
    let p = Promise.resolve(0);
    for (let i = 0; i < 200000; i++) {
        p = p.then(value => value + (i & 3));
    }
    return p;
}

async function awaitLoop() {
    let total = 0;
    for (let i = 0; i < 10000000; i++) {
        total += await i;
    }
    return total;
}

async function awaitCalls() {
    async function leaf(value) {
        await null;
        return { value };
    }
    let total = 0;
    for (let i = 0; i < 1000000; i++) {
        total += (await leaf(i)).value;
    }
    return total;
}

async function pendingFanOut() {
    const resolvers = [];
    const waiting = [];
    for (let i = 0; i < 100000; i++) {
        waiting.push(new Promise(resolve => resolvers.push(resolve)).then(v => v * 2));
    }
    resolvers.forEach((resolve, i) => resolve(i));
    const values = await Promise.all(waiting);
    return values.length;
}

async function asyncGenerator() {
    async function* numbers(count) {
        for (let i = 0; i < count; i++) yield i;
    }
    let total = 0;
    for await (const value of numbers(20000)) total += value;
    return total;
}

async function thenables() {
    let total = 0;
    for (let i = 0; i < 100000; i++) {
        total += await { then(resolve) { resolve(1); } };
    }
    return total;
}

const selected = globalThis.process?.argv?.[2];
const cases = [
    ["then-chain", thenChain],
    ["await-loop", awaitLoop],
    ["await-calls", awaitCalls],
    ["pending-fan-out", pendingFanOut],
    ["async-generator", asyncGenerator],
    ["thenables", thenables],
];

(async () => {
    let matched = false;
    for (const [name, body] of cases) {
        if (selected && selected !== name) continue;
        matched = true;
        await measure(name, body);
    }
    if (!matched) throw new Error("Unknown benchmark: " + selected);
})();
