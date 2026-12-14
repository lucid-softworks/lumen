// Run as a script. For the library case prepend "var module = {};" followed by
// escape-string-regexp@4.0.0/index.js. Prepend "var verify = true;" to print
// all outputs and observable match state once, including malformed inputs.
function counters(records) {
  var rows = records.split(/;/), count = 0, dropped = 0;
  for (var i = 0; i < rows.length; i++) {
    var m = /^([a-z]+)=(\d+)x(\d+)$/.exec(rows[i]);
    if (m) count += +m[2] * +m[3];
    else dropped++;
  }
  return count + " units, rejected=" + dropped;
}

function references(markdown) {
  var link = /\[([^\]]+)\]\(([^)]+)\)/g, m, out = [];
  while ((m = link.exec(markdown)) !== null) {
    out.push(m[2] + "#" + m.index + "-" + link.lastIndex + " " + m[1]);
  }
  return out.join("\n") + "|" + link.lastIndex;
}

function redact(urls) {
  var out = [];
  for (var i = 0; i < urls.length; i++) {
    var path = urls[i].replace(/[?#].*$/, "");
    out.push(path.replace(/\/[a-f0-9]{8}(?=\/|$)/g, "/private"));
  }
  return out.join(" ");
}

var seed = 379;
function next() {
  seed = (seed * 48271) % 2147483647;
  return seed;
}
var events = [], docs = [], paths = [], terms = [];
for (var batch = 0; batch < 17; batch++) {
  var records = [], source = "", urls = [];
  for (var k = 0; k < 75 + batch; k++) {
    var id = next().toString(16);
    records.push(next() % 5 ? "bolt=" + (next() % 500) + "x" + k : "part=999x!");
    source += next() % 4 ? " 🪁 [fig " + k + "](./図/" + id + ") " : " []() ";
    urls.push("/org/" + id + "/résumé/" + (next() % 3 ? id : id + "!") + "?key=" + next());
  }
  events.push(records.join(";") + ";broken=" + "9".repeat(batch * 13));
  docs.push(source + "[incomplete](" + "x".repeat(batch * 29));
  paths.push(urls);
  terms.push("v" + next() + ".[" + "a+b-$^".repeat(batch) + "]?");
}

function measure(name, fn, data) {
  var check = typeof verify !== "undefined" && verify;
  var rounds = check ? 1 : 500, hash = 0, outputs = [];
  var start = Date.now();
  for (var pass = 0; pass < rounds; pass++) {
    for (var i = 0; i < data.length; i++) {
      var result = fn(data[i]);
      var state = RegExp.lastMatch + "|" + RegExp.$1 + "|" + RegExp.$2;
      if (check) console.log(JSON.stringify([name, i, result, state]));
      outputs.push(state, result);
    }
  }
  var elapsed = Date.now() - start;
  for (var j = 0; j < outputs.length; j++) hash = digest(outputs[j], hash);
  if (!check) console.log(name, hash, elapsed);
}

function digest(s, h) {
  for (var i = 0; i < s.length; i++) h = (h * 17 + s.charCodeAt(i)) | 0;
  return h;
}
measure("inventory", counters, events);
measure("markdown", references, docs);
measure("redaction", redact, paths);
if (typeof module !== "undefined" && typeof module.exports === "function")
  measure("escape", module.exports, terms);
