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
var cases=["","a","b","abc","123","a-b","x=1,x=2","猫","😀","\uD800","abacab","\r\n","  abc_42 bb","\u205f", "a".repeat(1024)+"b"];
var out=[];
function scanUnits(text) {
  var r=/(ab)|(a*)b|([a-z]+)|([0-9]{1,3})|([^\w\s])/g, m, parts=[];
  while ((m=r.exec(text))) {
    parts.push(m[0]);parts.push(m.index);parts.push(r.lastIndex);
    if(m[1])parts.push(m[1]);
    if(m[2])parts.push(m[2]);
    if(m[3])parts.push(m[3]);
    if(m[4])parts.push(m[4]);
    if(m[5])parts.push(m[5]);
  }
  return parts.join(",");
}
function edits(text){
  var o=[];
  for(var j=0;j<2;j++){
    o.push(text.replace(/a+(?=b|$)/g,"!"));
    o.push(text.replace(/\b\w+\b/g,"?"));
    o.push(text.replace(/a{1,3}(?!c)/g,"_"));
  }
  return o.join(" ");
}
for(var k=0;k<cases.length;k++){
  var s=cases[k];
  out.push([scanUnits(s),RegExp.lastMatch,RegExp.$1,RegExp.$3,RegExp.$5,edits(s),RegExp.input,RegExp.lastMatch]);
}
console.log(JSON.stringify(out));
