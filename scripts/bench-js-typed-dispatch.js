// Classic script. Prepend var rounds = ... and var seeds = ... to vary inputs.
// Each row reports elapsed milliseconds and one final state per seed.
if (typeof rounds === "undefined") var rounds = 1200000;
if (typeof seeds === "undefined") var seeds = [3, 149, 7349];

function dispatch(n, seed) {
  function plus(x) { return (this.delta + x) | 0; }
  function minus(x) { return (x - this.delta) | 0; }
  function xor(x) { return x ^ this.delta; }
  let table = [plus, minus, xor, plus];
  table.delta = seed;
  for (let i = 0; i < n; i++) {
    if (i === (n >> 1)) table[3] = minus;
    seed = table[(seed + i) & 3](seed + i);
  }
  return seed;
}

function binary(n, seed) {
  let buffer = new ArrayBuffer(2048);
  let words = new Uint16Array(buffer), bytes = new Uint8Array(buffer);
  for (let i = 0; i < n; i++) {
    words[i & 1023] = seed + i;
    seed = (seed + bytes[(i * 7) & 2047]) | 0;
  }
  return seed;
}

function vm(n, seed) {
  let code = new Uint8Array(256), registers = new Int32Array(8);
  for (let i = 0; i < 256; i++) code[i] = ((i * 37) ^ seed) >>> 2;
  for (let i = 0; i < n; i++) {
    let op = code[i & 255], k = op & 7;
    switch (op >>> 6) {
      case 0: registers[k] += seed; break;
      case 1: registers[k] ^= i; break;
      case 2: registers[k] -= registers[(k + 1) & 7]; break;
      default: registers[k] = registers[k] >>> 1;
    }
    seed = (seed + registers[k]) | 0;
  }
  return seed;
}

function stream(n, seed) {
  let state = { samples: new Float32Array(4096), x: seed / 10000 };
  for (let i = 0; i < n; i++) {
    let k = i & 4095;
    state.x = state.x * 0.75 + state.samples[k] * 0.2 + (i & 7) * 0.05;
    state.samples[k] = state.x;
  }
  return state.samples[seed & 4095];
}

for (let f of [dispatch, binary, vm, stream]) {
  let out = [], start = Date.now();
  for (let seed of seeds) out.push(f(rounds, seed));
  console.log(f.name, Date.now() - start, out.join(","));
}
