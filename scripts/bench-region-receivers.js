// Run as a classic script. Prepend "var rounds = 64;" for a quick check.
function Cell(a, b) {
  this.a = a;
  this.b = b;
}
function configure(factory, value) {
  return factory(value);
}

// Decode a postfix instruction stream and evaluate the resulting binary AST.
// Negative opcodes consume two operands. Reject underflow and trailing values.
function execute(node, input) {
  if (typeof node === "number") {
    if (node === 0) return input;
    return node;
  }
  if (node[0] === -1) return execute(node[1], input) + execute(node[2], input);
  return execute(node[1], input) - execute(node[2], input);
}
function decode(code, input) {
  var stack = null;
  for (var i = 0; i < code.length; ++i) {
    var op = code[i];
    if (op >= 0) stack = new Cell(op, stack);
    else {
      if (stack === null) return -1;
      var lhs = stack.b;
      if (lhs === null) return -1;
      stack = new Cell([op, lhs.a, stack.a], lhs.b);
    }
  }
  if (stack === null) return -1;
  if (stack.b !== null) return -1;
  var total = 0;
  for (var j = 0; j < 100; ++j) total = total + execute(stack.a, input + j);
  return total;
}
function formula(seed) {
  var operator = configure(function (limit) {
    return function (x) { if (x < limit) return -1; return -2; };
  }, 48);
  var op = operator(seed);
  if (seed === 0) return decode([op], seed);
  if (seed === 1) return decode([0, seed], seed);
  return decode([0, seed, op, 2, 0, -1, op, seed, 0, op, -2], seed);
}

// Clip a persistent list of line segments. An empty intersection
// contributes no length. Overlapping segments contribute independently.
function coverage(list, low, high) {
  var total = 0;
  while (list instanceof Cell) {
    var span = list.a;
    var start = span[0], end = span[1];
    if (start < low) start = low;
    if (high < end) end = high;
    if (start < end) total = total + (end - start);
    list = list.b;
  }
  return total;
}
function clipping(seed) {
  var segment = configure(function (width) {
    return function (start) { return [start, start + width]; };
  }, seed - 8);
  var spans = null;
  for (var i = 0; i < 600; ++i) spans = new Cell(segment(i), spans);
  return coverage(spans, seed, 500 - seed);
}

// Translate the leaves of a scene hierarchy, then sum their Manhattan
// distances from the screen origin.
function scene(depth, x, y) {
  if (depth === 0) return [x, y];
  return new Cell(scene(depth - 1, x - depth, y), scene(depth - 1, x, y + depth));
}
function project(node, move) {
  if (node instanceof Cell) return new Cell(project(node.a, move), project(node.b, move));
  return move(node);
}
function distance(node) {
  if (node instanceof Cell) return distance(node.a) + distance(node.b);
  var x = node[0], y = node[1];
  if (x < 0) x = -x;
  if (y < 0) y = -y;
  return x + y;
}
function viewport(seed) {
  var offset = configure(function (origin) {
    return function (dx) {
      return function (p) { return [p[0] + dx, p[1] - origin]; };
    };
  }, seed);
  var shift = offset(seed - 40);
  return distance(project(scene(8, seed, 0), shift));
}


// Count matching route endpoints between two batches of shipment records.
// Rows store origin and destination, each as a depot and zone pair.
function connections(left, right) {
  var count = 0;
  while (left instanceof Cell) {
    var arrival = left.a;
    var cursor = right;
    while (cursor instanceof Cell) {
      var departure = cursor.a;
      if (arrival[2] === departure[0]) {
        if (arrival[3] === departure[1]) ++count;
      }
      cursor = cursor.b;
    }
    left = left.b;
  }
  return count;
}
function routes(seed) {
  var route = configure(function (zone) {
    return function (a, b) { return [a, zone, b, zone]; };
  }, seed);
  var inbound = null, outbound = null;
  for (var i = 0; i < 48; ++i) {
    inbound = new Cell(route(i, seed - i), inbound);
    outbound = new Cell(route(i, seed + i), outbound);
  }
  return connections(inbound, outbound);
}

// Decode blocks of samples and compare adjacent moving sums to measure
// rapid level changes. Use the magnitude of each difference.
function variation(blocks) {
  var total = 0;
  while (blocks instanceof Cell) {
    var samples = blocks.a;
    for (var j = 4; j < samples.length - 3; ++j) {
      var before = samples[j - 4] + samples[j - 3] + samples[j - 2] + samples[j - 1];
      var after = samples[j] + samples[j + 1] + samples[j + 2] + samples[j + 3];
      if (before < after) total = total + (after - before);
      else total = total + (before - after);
    }
    blocks = blocks.b;
  }
  return total;
}
function signal(seed) {
  var sample = configure(function (limit) {
    return function (t) { if (t < limit) return t; return limit - t; };
  }, seed);
  var blocks = null;
  for (var i = 0; i < 10; ++i) {
    var data = new Array(80);
    for (var t = 0; t < data.length; ++t) data[t] = sample(t + i);
    blocks = new Cell(data, blocks);
  }
  return variation(blocks);
}

function measure(name, run) {
  var start = Date.now(), state = 31, sum = 0;
  for (var i = 0; i < iterations; ++i) {
    state = (state * 16807) % 2147483647;
    sum += run(state % 101);
  }
  console.log(name, Date.now() - start, sum);
}
var iterations = typeof rounds === "undefined" ? 20000 : rounds;
measure("formula", formula);
measure("clipping", clipping);
measure("viewport", viewport);
measure("routes", routes);
measure("signal", signal);
