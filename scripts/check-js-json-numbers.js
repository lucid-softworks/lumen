// Run in each JS shell and compare stdout. Include arbitrary binary64
// patterns, both signs of powers of ten, and non-integral ratios.
let seed = 1789;
function nextWord() {
  seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
  return seed;
}

const data = [];
const view = new DataView(new ArrayBuffer(8));
for (let i = 0; i < 20000; i++) {
  view.setUint32(0, nextWord());
  view.setUint32(4, nextWord());
  data.push(view.getFloat64(0));
}
for (let e = -320; e <= 308; e++) {
  // Avoid engine-specific rounding of Math.pow.
  const value = Number("1e" + e);
  data.push(value, -value);
}
for (let i = 0; i < 10000; i++) data.push((nextWord() - 1e9) / (1 + nextWord()));

const text = JSON.stringify(data);
if (text !== JSON.stringify(JSON.parse(text))) throw Error("Failed JSON round trip");
console.log(text);
