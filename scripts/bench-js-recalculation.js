// Run as a script with Node or Lumen. The default is a short differential
// check. Prepend "var repetitions = 2000;" for timings. Optional CommonJS
// toposort@2.0.2 can be prepended after "var module = {exports:{}};".
var rounds = typeof repetitions === "number" ? repetitions : 5;
function Cell(value) { this.value = value; }
function Batch() { this.tasks = new Array(); }
Batch.prototype.run = function () {
  for (var i = 0; i < this.tasks.length; i++) {
    var task = this.tasks[i];
    task.apply();
  }
};

// Invoice spreadsheet. Reprice line items, accumulate subtotals in order,
// and rebind a quantity cell halfway through the editing session.
function Line(price, quantity, total) {
  this.price = price;
  this.qty = quantity;
  this.total = total;
}
Line.prototype.apply = function () {
  this.total.value = this.price.value * this.qty.value + this.total.value;
};
function invoice(n, edits, seed) {
  var sheet = new Batch(), total = new Cell(0), volume = new Cell(seed);
  var result = 0;
  for (var i = 0; i < n; i++) {
    var price = new Cell((i + seed) * 3);
    sheet.tasks.push(new Line(price, volume, total));
  }
  for (var j = 0; j < edits; j++) {
    total.value = 0;
    volume.value = j + 1;
    if (j == 13) sheet.tasks[seed].qty = new Cell(1);
    sheet.run();
    result = result + total.value;
  }
  return result;
}

// Two-way accounting transfers. Repeated endpoints and a feedback edge
// form a cycle. A live edit replaces a debit with a credit.
function Credit(from, to, fee) { this.from = from; this.to = to; this.fee = fee; }
function Debit(from, to, fee) { this.from = from; this.to = to; this.fee = fee; }
Credit.prototype.apply = function () { this.to.value = this.from.value + this.fee.value; };
Debit.prototype.apply = function () { this.to.value = this.from.value - this.fee.value; };
function reconcile(n, days, seed) {
  var batch = new Batch(), fee = new Cell(seed), balance = new Cell(1000);
  var previous = balance;
  for (var i = 0; i < n; i++) {
    var next = new Cell(0);
    if (i & 1) batch.tasks.push(new Credit(previous, next, fee));
    else batch.tasks.push(new Debit(previous, next, fee));
    previous = next;
  }
  batch.tasks.push(new Debit(previous, balance, fee));
  for (var j = 0; j < days; j++) {
    if (j == 7) batch.tasks[0] = new Credit(balance, batch.tasks[0].to, fee);
    fee.value = j + seed;
    batch.run();
  }
  return balance.value;
}

// Replan a production schedule with parallel predecessors, varying start
// dates and a maintenance window added after the initial plan.
function Stage(start, duration, finish) {
  this.start = start;
  this.duration = duration;
  this.finish = finish;
}
Stage.prototype.apply = function () {
  this.finish.value = this.start.value + this.duration.value;
};
function schedule(n, changes, seed) {
  var calendar = new Batch(), release = new Cell(0), dates = new Array();
  dates.push(release);
  for (var i = 1; i <= n; i++) {
    var finish = new Cell(0);
    var start = dates[(i - 1) >> 1];
    calendar.tasks.push(new Stage(start, new Cell(i + seed), finish));
    dates.push(finish);
  }
  var total = 0;
  for (var j = 0; j < changes; j++) {
    release.value = j;
    if (j == seed) calendar.tasks.push(new Stage(dates[n], new Cell(seed), dates[1]));
    calendar.run();
    total = total + dates[n].value + dates[1].value;
  }
  return total;
}

function check(name, simulate) {
  var start = Date.now(), result = 0, state = 71;
  for (var i = 0; i < rounds; i++) {
    state = (state * 73 + 17) & 65535;
    result += simulate(40 + (state & 31), 26 + (state & 7), 1 + (state & 15));
  }
  console.log(name, result, Date.now() - start);
}
check("invoice", invoice);
check("transfers", reconcile);
check("calendar", schedule);

if (typeof module !== "undefined" && typeof module.exports === "function") {
  var sort = module.exports, checksum = 0;
  for (var trial = 1; trial <= 40; trial++) {
    var nodes = [], edges = [];
    for (var k = 0; k < 10 + trial; k++) {
      nodes.push({ id: k & 3 });
      if (k) edges.push([nodes[(k - 1) >> 1], nodes[k]]);
    }
    if (trial % 3 === 0) edges.push([nodes[k - 1], nodes[0]]);
    try {
      var order = sort(edges);
      if (trial % 3 === 0) throw Error("missed cycle");
      for (var edge of edges) {
        if (order.indexOf(edge[0]) >= order.indexOf(edge[1])) throw Error("bad order");
      }
      checksum += schedule(order.length, 3, trial);
    } catch (error) {
      if (trial % 3 || !/Cyclic dependency/.test(error.message)) throw error;
      checksum--;
    }
  }
  console.log("toposort", checksum);
}

// More short inputs include zero trips and edits occurring at loop boundaries.
// Replace the implementation after warmup, then force a throwing prototype
// setter. Both effects must run exactly once per affected operation.
function differential() {
  var result = 0;
  for (var k = 0; k < 110; k++) {
    var n = 8 + ((k * 13) & 31), t = (k * 7) & 15, seed = 1 + (k & 3);
    result += invoice(n, t, seed) + reconcile(n, t, seed) + schedule(n, t, seed);
  }
  console.log("generated", result);
}
differential();
var calls = 0, save = Line.prototype.apply;
Line.prototype.apply = function () { calls++; return save.call(this); };
console.log("changed", invoice(5, 7, 3), calls);
Line.prototype.apply = save;
Object.defineProperty(Line.prototype, "price", {
  set: function (x) { calls++; throw x.value; }
});
try { invoice(12, 14, 1); } catch (x) { console.log("thrown", x, calls); }
