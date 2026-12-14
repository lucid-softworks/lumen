// Run standalone, or prepend "var module = {};" and escape-string-regexp@4.0.0/index.js.
// Each group models repeated queries between edits. Include complete output in the digest.
var log = [], source = "", paths = [], seed = 947;
for (var n = 0; n < 90; n++) {
  seed = seed * 16807 % 2147483647;
  log.push(n % 6 ? "[warn] shard-" + seed % 11 + ": " + seed : "[broken");
  source += "a_" + seed + " += " + n + " * β;\n";
  paths.push(n % 4 ? "/shop/" + seed + "/item/café?q=." : "////" + n);
}

function totals(rows) {
  var count = 0;
  for (var k = 0; k < rows.length; k++) {
    var m = /^\[(\w+)\] shard-(\d+): (\d+)$/.exec(rows[k]);
    if (m) count += +m[3] % (+m[2] + 1);
  }
  return count;
}

function identifiers(code) {
  var re = /([a-z_]\w*)|(\d+)|([^\s])/g, match, end = 0, out = [];
  while ((match = re.exec(code))) {
    if (match.index < end || re.lastIndex <= end) throw Error("cursor");
    end = re.lastIndex;
    if (match[1]) out.push(match[1]);
  }
  return out.join(",") + "/" + re.lastIndex;
}

function sitemap(routes) {
  var out = [];
  for (var i = 0; i < routes.length; i++) {
    var clean = routes[i].replace(/\?.*$/, "").replace(/\/\d+(?=\/)/g, "/:key");
    out.push(clean);
  }
  return out.join("\n");
}

function measure(name, fn, input) {
  var checksum = 0, start = Date.now();
  for (var edit = 0; edit < 32; edit++) {
    if (typeof input === "string") input += " new_" + edit + ".*-";
    else input[edit] = edit % 2 ? "/x/" + edit + "/😀?" : "[info] shard-2: " + edit;
    for (var pass = 0; pass < 24; pass++) {
      /reset(.)/.exec("reset!");
      var result = fn(input);
      var state = RegExp.lastMatch + ":" + RegExp.$1;
      checksum = (checksum * 17 + state.length + (typeof result === "string" ? result.length : result)) | 0;
    }
    var text = result + "|" + state;
    for (var j = 0; j < text.length; j++) checksum = (checksum * 33 ^ text.charCodeAt(j));
  }
  console.log(name + " " + checksum + " " + (Date.now() - start) + "ms");
}
// Prepend "var stream = true;" for the changing-every-call control.
function runStream() {
  var start = Date.now(), check = 0;
  for (var n = 0; n < 200; n++) {
    log[n % 90] = "[err] shard-" + (n % 11) + ": " + (n * 31);
    paths[n % 90] = "/site/" + n + "/shop/" + n + "?x=1";
    check += totals(log) + sitemap(paths).length + identifiers(source + n).length;
  }
  console.log("stream " + check + " " + (Date.now() - start));
}

if (typeof stream !== "undefined" && stream === true) {
  runStream();
} else {
  measure("events", totals, log);
  measure("lexer", identifiers, source);
  measure("routes", sitemap, paths);
  if (typeof module !== "undefined" && typeof module.exports === "function")
    measure("escape-string-regexp", module.exports, source);
}
