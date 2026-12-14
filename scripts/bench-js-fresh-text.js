// Pre-generate distinct batches so timings measure processing, not data generation.
// Every query sees a different source string and new records in every array slot.
var batches = [], seed = 101;
for (var i = 0; i < 256; i++) {
  var events = [], routes = [], code = [];
  for (var j = 0; j < 90; j++) {
    seed = seed * 16807 % 2147483647;
    events.push(seed % 7 ? "[warn] shard-" + (seed % 19) + ": " + seed : "broken " + seed);
    routes.push("/store/" + seed + (seed % 3 ? "/café" : "/🐚") + "?q=" + j);
    code.push("item_" + seed + " += " + j + " * β;");
  }
  batches.push({events: events, paths: routes, source: code.join("\n")});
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

var check = 0, start = Date.now();
for (var i = 0; i < batches.length; i++) {
  var batch = batches[i];
  var n = totals(batch.events);
  var names = identifiers(batch.source);
  var paths = sitemap(batch.paths);
  check = (check * 17 + n + names.length + paths.length + RegExp.lastMatch.length) | 0;
}
console.log("fresh " + check + " " + (Date.now() - start));

// Optional untimed differential check. Prepend "var verifyFresh = true;" to
// compare every output string and the last successful match across engines.
if (typeof verifyFresh !== "undefined" && verifyFresh) {
  for (var k = 0; k < batches.length; k++) {
    var row = batches[k];
    console.log(JSON.stringify([
      totals(row.events), RegExp.lastMatch, RegExp.$1,
      identifiers(row.source), RegExp.lastMatch, RegExp.$1,
      sitemap(row.paths), RegExp.lastMatch, RegExp.input
    ]));
  }
}
