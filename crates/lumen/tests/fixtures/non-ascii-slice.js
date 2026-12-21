// String.prototype.slice / substring on strings mixing ASCII, BMP, astral characters, lone surrogates and
// the engine's smuggle range, sliced at random code-unit indices (deterministic). The checksum and the
// round-trip count were recorded from Node.js.
// Deterministic differential test: slice/substring on mixed strings, compared as code-unit arrays.
let seed = 12345; const rnd = (n) => { seed = (seed * 1103515245 + 12345) & 0x7fffffff; return seed % n; };
const pieces = ["a", "bc", "hello world ", "é", "naïve", "日本語", "😀", "🚀x", "\uD800", "\uDFFF", "\uDBFF\uDFFF", "\u{10F800}", "\u{10FFFF}", "z".repeat(70), "\uD83D", "\uDE00", "—"];
const out = []; let checksum = 0;
for (let t = 0; t < 3000; t++) {
  let s = ""; const parts = 1 + rnd(40); for (let k = 0; k < parts; k++) s += pieces[rnd(pieces.length)];
  if (rnd(3) === 0) s = "q".repeat(rnd(300)) + s;            // long ASCII prefixes exercise the window skip
  const L = s.length;
  const a = rnd(L + 3) - 1, b = rnd(L + 3) - 1;               // include -1 and past-the-end
  for (const r of [s.slice(a), s.slice(a, b), s.substring(a, b), s.slice(-rnd(L + 1)), s.substring(rnd(L + 1))]) {
    let h = r.length; for (let i = 0; i < r.length; i++) h = (h * 31 + r.charCodeAt(i)) | 0;
    checksum = (checksum * 17 + h) | 0;
    if (t < 40) out.push(Array.from({ length: r.length }, (_, i) => r.charCodeAt(i).toString(16)).join(" "));
  }
}
// Round-trips: sliced pieces re-joined must equal the original.
let rt = 0;
for (let t = 0; t < 500; t++) { let s = ""; for (let k = 0; k < 30; k++) s += pieces[rnd(pieces.length)]; const m = rnd(s.length + 1); if (s.slice(0, m) + s.slice(m) === s) rt++; }
if (checksum !== -940671633) throw new Error("checksum " + checksum);
if (rt !== 500) throw new Error("roundtrip " + rt);
"passed"
