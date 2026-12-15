// Classic script. Supply rounds or seeds before loading to vary the inputs.
// Print elapsed milliseconds and deterministic final state for each workload.
if (typeof rounds === "undefined") var rounds = 24;
if (typeof seeds === "undefined") var seeds = [7, 331, 7907];

function stereo(rounds, seed) {
  function mix(src, dst, n) {
    var i = 0, j = 0;
    while (i < n) dst[j++] = (src[i++] + src[i++]) * 0.5;
    return j;
  }
  const input = new Int16Array(65536);
  const output = new Float32Array(32768);
  for (let i = 0; i < input.length; i++) input[i] = (seed * i) ^ (i >>> 3);
  let sum = 0;
  for (let k = 0; k < rounds; k++) {
    let count = mix(input, output, input.length - (k & 15));
    sum += output[(seed + k) % count] + output[count - 1];
    input[(seed * k) & 65535] = sum;
  }
  return sum;
}

function telemetry(rounds, seed) {
  function write(channel, i, value) {
    if (channel.live || channel.retry()) channel.samples[i + channel.start] = value;
  }
  function read(channel, i) {
    if (channel.live || channel.retry()) return channel.samples[i + channel.start];
    return -1;
  }
  let retries = 0;
  const channel = {
    live: true, start: seed & 31, samples: new Uint16Array(1056),
    retry() { return (++retries & 7) === 0; }
  };
  let sum = 0;
  for (let i = 0; i < rounds * 8192; i++) {
    channel.live = ((i + seed) & 31) !== 0;
    write(channel, i & 1023, i * seed + sum);
    sum = (sum + read(channel, (i - 11) & 1023)) | 0;
  }
  return sum ^ retries;
}

function counters(rounds, seed) {
  function tick(s) {
    if (--s.delay <= 0) s.delay = s.period;
    s.value = (s.value + s.delay) ^ s.mask;
    s.total += s.value >>> s.shift;
  }
  const a = {delay: 2, period: 31, value: 0, mask: seed, total: 0, shift: 2};
  const b = {delay: 3, period: 47, value: 1, mask: seed + 2, total: 0, shift: 3, id: seed};
  for (let i = 0; i < rounds * 16384; i++) tick((i & 1) ? a : b);
  return a.total + b.total;
}

for (const workload of [stereo, telemetry, counters]) {
  const start = Date.now(), totals = [];
  for (const seed of seeds) totals.push(workload(rounds, seed));
  console.log(workload.name, Date.now() - start, totals.join(","));
}
