// Compare stdout byte-for-byte with Node. Keep the seed fixed so a differing
// line identifies a reproducible pattern, subject, flags and starting offset.
var seed = 153;
function pick(values) {
  seed = (Math.imul(1664525, seed) + 1013904223) >>> 0;
  return values[(seed >>> 8) % values.length];
}

var atoms = ["a", "b", ".", "[ab]", "(a|b)", "(b|ab)", "(?:a?)", "(a*)",
             "(?i:a)", "(?-i:A)", "(?:a|)", "(?:(a)|(b))", "[^b]", "🐚"];
var counts = ["", "+", "*", "*?", "??", "{1,3}", "{0,2}?", "+?"];
var assertions = ["", "^", "(?=(a*))", "(?!b)", "(?<=(a|b))", "(?<!aa)", "(?=(?!b)(.))"];
var tails = ["", "$", "a", "b$", "(?=a)", "(?<!b)", "(?:a|ab)", "(a)\\1"];
for (var n = 0; n < 5000; n++) {
  var pattern = pick(assertions) + pick(atoms) + pick(counts) +
    pick(atoms) + pick(counts) + pick(tails);
  var flags = pick(["dg", "dgy", "dgi", "dgu", "dgis", "dgv"]);
  var text = "";
  var length = pick([0, 1, 2, 4, 7, 9]);
  for (var k = 0; k < length; k++) text += pick(["a", "a", "A", "b", "🐚", "\n"]);
  var re = new RegExp(pattern, flags);
  // Avoid starting inside a surrogate pair in Unicode modes.
  var start = text.startsWith("🐚") ? 0 : pick([0, 0, 1]);
  re.lastIndex = start;
  var m = re.exec(text);
  console.log(JSON.stringify([pattern, flags, text, start, re.lastIndex, m, m && m.indices]));
}
