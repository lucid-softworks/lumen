// Compare stdout byte-for-byte across engines. Include all captures, replacement
// text, cursor positions and legacy RegExp state, including lone surrogates.
var seed = 31337;
var rows = [];
var table = [
  "", "  ", "a", "b", "abc", "$&", "𐐀", "x=3", "x=🐚", "x=", "\n", "\r\n",
  "猫", "-".repeat(128), "__proto__", "\\", "\ud800"
];

function scan(lines) {
  var r = /(?:^|,)([a-z]+)=([^,]*)/gu, m, out = [];
  for (var n = 0; n < lines.length; n++) {
    var part = lines[n].v;
    while ((m = r.exec(part))) out.push(m[1] + "=" + m[2] + ":" + r.lastIndex + ":" + m.index);
    out.push(part.replace(/(x)=(\d*)/g, "$2:$1$&").split(/(,)|(;)/).join("|"));
  }
  return out.join("/");
}

function verify(s) {
  /prefix(.)/.exec("prefix?");
  var value = scan(s);
  console.log(JSON.stringify([
    value, RegExp.input, RegExp.$1, RegExp.$2, RegExp.leftContext, RegExp.rightContext
  ]));
}

for (var j = 0; j < 25; j++) rows.push({v: "x=z,y=123"});
for (var i = 0; i < 140; i++) {
  seed = seed * 16807 % 2147483647;
  rows[i % 25].v = table[seed % table.length] + ",b=" + table[i % table.length];
  verify(rows);
  verify(rows);
  verify(rows);
}
var reads = 0;
Object.defineProperty(rows[5], "v", {get() { reads++; return "x=" + reads; }});
verify(rows);
verify(rows);
console.log(reads);
