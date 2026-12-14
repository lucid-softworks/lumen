// Run with Node or Lumen. Prepend var rounds=20000; for timing.
// For dependency ordering, also prepend var module={exports:{}};
// followed by the unchanged index.js from toposort@2.0.2.
var trials = typeof rounds === "number" ? rounds : 20;
// Prepend var rebuild=true; to change the model on every scenario.
var rebuildEachTime = typeof rebuild !== "undefined" && rebuild;
// Prepend var shortRuns=true; for one to four updates per scenario.
var updateMask = typeof shortRuns !== "undefined" && shortRuns ? 3 : 15;

// Reprice a workbook with a mix of wholesale and retail lines. Edits
// change both prices and the mapping from a line to its quantity cell.
function Units(n) { this.count = n; }
function Retail(q, p) { this.units = q; this.price = p; }
function Wholesale(q, p) { this.units = q; this.price = p; }
Retail.prototype.amount = function (tax) { return this.units.count * this.price + tax; };
Wholesale.prototype.amount = function (tax) { return this.units.count * this.price - tax; };
function workbook(n, edits, seed) {
  var rows = new Array(), shared = new Units(seed), total = 0;
  for (var i = 0; i < n; i++) {
    var q = new Units(i + 1);
    if ((seed + i) & 2) rows.push(new Retail(q, i + seed));
    else rows.push(new Wholesale(q, i + seed));
  }
  for (var day = 0; day < edits; day++) {
    shared.count = day;
    rows[(day + seed) & 7].units = shared;
    for (var j = 0; j < n; j++) {
      var row = rows[j];
      total = total + row.amount(day);
    }
  }
  return total;
}

// Relax difference constraints on a directed ring. Shortcuts and
// duplicate endpoints can change the earliest arrival in later passes.
function Stop(t) { this.time = t; }
function Route(a, b, d) { this.start = a; this.end = b; this.delay = d; }
function Express(a, b, d) { this.start = a; this.end = b; this.delay = d; }
Route.prototype.arrival = function () { return this.start.time + this.delay; };
Express.prototype.arrival = function () { return this.start.time + this.delay - 1; };
function timetable(n, passes, seed) {
  var origin = new Stop(0), last = origin, routes = new Array(), sum = 0;
  for (var i = 0; i < n; i++) {
    var next = new Stop(10000);
    if (i & seed) routes.push(new Express(last, next, seed));
    else routes.push(new Route(last, next, i + 1));
    last = next;
  }
  routes.push(new Route(last, origin, 1));
  for (var k = 0; k < passes; k++) {
    if (k == seed) routes[n - 1].start = origin;
    for (var j = n; j >= 0; j--) {
      var edge = routes[j], t = edge.arrival();
      if (t < edge.end.time) edge.end.time = t;
      sum = sum + edge.end.time;
    }
  }
  return sum;
}

// A worker queue with inherited cost estimates and changing priorities.
// Jobs that miss the current budget are deferred to the following batch.
function Job() {}
Job.prototype.cost = function (load) { return this.work + load; };
function Upload(w) { this.work = w; }
function Index(w) { this.work = w; }
Upload.prototype = new Job();
Index.prototype = new Job();
function queue(n, ticks, seed) {
  var jobs = new Array(), done = 0;
  for (var i = 0; i < n; i++) {
    if (i & 1) jobs.push(new Upload(i + seed));
    else jobs.push(new Index(i));
  }
  for (var k = 0; k < ticks; k++) {
    var budget = n + k, load = (k + seed) & 7;
    for (var j = 0; j < n; j++) {
      var job = jobs[j], cost = job.cost(load);
      if (cost <= budget) {
        budget = budget - cost;
        done = done + cost;
        job.work = seed + j;
      } else job.work = job.work - 1;
    }
    var swap = jobs[0];
    jobs[0] = jobs[load];
    jobs[load] = swap;
  }
  return done;
}
function check(label, run) {
  // Run successive scenarios against the same model, then rebuild it.
  // Vary scenario length even when the graph is unchanged. Include zero
  // trips and a short burst of constantly changing topology.
  var t = Date.now(), state = 91, result = 0, n, seed;
  for (var i = 0; i < trials; i++) {
    state = (state * 73 + 17) & 65535;
    if (rebuildEachTime || !(i & 15) || (i & 63) < 4) {
      n = 32 + ((state >> 3) & 63);
      seed = 1 + ((state >> 8) & 7);
    }
    result += run(n, ((state >> 4) & updateMask) + (updateMask === 3 ? 1 : 0), seed);
  }
  console.log(label, result, Date.now() - t);
}
check("workbook", workbook);
check("timetable", timetable);
check("queue", queue);
if (typeof module !== "undefined" && typeof module.exports === "function") {
  var sorted = 0, cycles = 0;
  for (var k = 8; k < 48; k++) {
    var nodes = [], edges = [];
    for (var j = 0; j < k; j++) {
      nodes.push({ id: j & 1 });
      if (j) edges.push([nodes[(j - 1) >> 1], nodes[j]]);
    }
    if (k & 1) edges.push([nodes[k - 1], nodes[0]]);
    try {
      var order = module.exports(edges);
      if (k & 1) throw Error("missed cycle");
      for (var pair of edges) {
        if (order.indexOf(pair[0]) >= order.indexOf(pair[1])) throw Error("bad order");
      }
      sorted += queue(order.length, 8, order[0].id + 1);
    } catch (err) {
      if (!(k & 1) || !/Cyclic dependency/.test(err.message)) throw err;
      cycles++;
    }
  }
  console.log("toposort", sorted, cycles);
}
