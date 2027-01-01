// Run with target/release/lumen-cli scripts/bench-structured-clone.js.
// Compare paired runs of the same script, excluding setup and warmup.
const records = Array.from({ length: 100 }, (_, id) => ({
  id, name: "item-" + id, flags: [true, false, null], nested: { count: id + 1 },
}));
const graph = { map: new Map(), set: new Set() };
for (const record of records) {
  graph.map.set(record, graph);
  graph.set.add(record);
}
const buffer = new ArrayBuffer(65536);
const views = Array.from({ length: 32 }, (_, offset) => new Uint8Array(buffer, offset, 128));
views[0][1] = 42;

function bench(name, input, check) {
  for (let i = 0; i < 5; i++) check(structuredClone(input));
  const start = performance.now();
  let copy;
  for (let i = 0; i < 100; i++) copy = structuredClone(input);
  const elapsed = performance.now() - start;
  if (!check(copy)) throw Error(name);
  console.log(name, elapsed);
}
bench("records", records, c => c[99] !== records[99] && c[99].nested.count === 100);
bench("cycles", graph, c => c.map.size === 100 && c.map.get(c.set.values().next().value) === c);
bench("views", views, c => c[0].buffer !== buffer && c[0].buffer === c[31].buffer && c[1][0] === 42);
