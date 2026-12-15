// Run as a classic script. Set globalThis.seed or globalThis.rounds before
// loading to vary the input or to run a short interpreter parity check.
(function (seed, rounds) {
  function random() {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    return seed;
  }

  // Parse a document with section references, then expand the references in
  // reverse order so source line numbers remain valid through each edit.
  const lines = [];
  for (let j = 0; j < 800; ++j) {
    lines.push(j % 7 ? "Body " + random() : "@include " + (random() % 3));
  }
  const sections = [["A", "B"], ["Résumé", "🦊", "C"], ["Header"]];
  const text = lines.join("\r\n");
  function document() {
    const parts = text.split(/\r?\n/);
    for (let i = parts.length - 1; i >= 0; --i) {
      const match = /^@include (\d+)$/.exec(parts[i]);
      if (match) parts.splice(i, 1, ...sections[+match[1]]);
    }
    return parts.join("\n");
  }

  // Decode a sequence of little-endian length-prefixed PCM blocks.
  const bytes = new Uint8Array(65536);
  let end = 0;
  while (end + 512 <= bytes.length) {
    const count = 1 + random() % 254;
    bytes[end++] = count;
    bytes[end++] = count >> 8;
    for (let i = 0; i < count * 2; ++i) bytes[end++] = random() >>> 24;
  }
  function decode() {
    const samples = new Int16Array(end / 2);
    let n = 0;
    for (let p = 0; p < end;) {
      const size = bytes[p] | (bytes[p + 1] << 8);
      p += 2;
      if (p + 2 * size > end) throw Error("truncated");
      for (let j = 0; j < size; ++j, p += 2) {
        samples[n++] = bytes[p] | (bytes[p + 1] << 8);
      }
    }
    return samples.subarray(0, n);
  }

  // Alias the same backing buffer through different views and overlap writes.
  function buffer() {
    const out = new Uint8ClampedArray(bytes.slice().buffer);
    const src = new Uint8Array(out.buffer, 2);
    for (let i = 0; i < src.length; ++i) out[i] = (src[i] - 80) * 1.5;
    return out;
  }

  function hash(data) {
    let h = 0;
    for (let i = 0; i < data.length; ++i) {
      const x = typeof data === "string" ? data.charCodeAt(i) : data[i];
      h = Math.imul(31, h) + x | 0;
    }
    return h;
  }
  function measure(name, fn) {
    const expected = hash(fn());
    const start = Date.now();
    for (let i = 0; i < rounds; ++i) {
      if (hash(fn()) !== expected) throw Error(name);
    }
    console.log(name, expected, Date.now() - start);
  }
  measure("document", document);
  measure("binary", decode);
  measure("buffer", buffer);
})(globalThis.seed ?? 17, globalThis.rounds ?? 12);
