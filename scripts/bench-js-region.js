// Run as a script in a fresh shell. Prefix with "var rounds = 64;" for a
// short interpreter check. Times in milliseconds are independent of scoring.
function Pair(left, right) {
  this.left = left;
  this.right = right;
}

function configure(factory, seed) {
  return factory(seed);
}

// Parse a prefix token stream. -1 is addition, -2 is subtraction.
// Each parse returns the expression and the next unread position.
function parse(tokens, pos) {
  var token = tokens[pos];
  if (token >= 0) return new Pair(token, pos + 1);
  var a = parse(tokens, pos + 1);
  var b = parse(tokens, a.right);
  return new Pair([token, a.left, b.left], b.right);
}

function evaluate(expr) {
  if (typeof expr === "number") return expr;
  if (expr[0] === -1) return evaluate(expr[1]) + evaluate(expr[2]);
  return evaluate(expr[1]) - evaluate(expr[2]);
}

function parseBatch(stream, count) {
  var result = 0;
  for (var k = 0; k < count; k++) {
    var tree = parse(stream, 0);
    if (tree.right !== stream.length) return -1;
    result = result + evaluate(tree.left);
  }
  return result;
}

function expressions(seed) {
  var next = configure(function (base) {
    return function (offset) { return base + offset; };
  }, seed);
  var x = next(2);
  return parseBatch([-1, -2, x, seed, -1, next(1), -2, x, next(4)], 120);
}

// Rebuild a hierarchy of interval bounds, then rebase each leaf.
function split(depth, start) {
  if (depth === 0) return [start, start + 1];
  return new Pair(split(depth - 1, start), split(depth - 1, start + depth));
}

function transform(node, fn) {
  if (node instanceof Pair) {
    return new Pair(transform(node.left, fn), transform(node.right, fn));
  }
  return fn(node);
}

function extent(node) {
  if (node instanceof Pair) return extent(node.left) + extent(node.right);
  return node[0] + node[1];
}

function rebase(seed) {
  var make = configure(function (offset) {
    return function () {
      return function (bounds) { return [bounds[0] + offset, bounds[1] + offset]; };
    };
  }, seed);
  var adjust = make();
  return extent(transform(split(8, seed), adjust));
}

// Replay a linked transaction log against an account ledger. Transfers
// may be rejected, so changing the event order changes the final balance.
function reconcile(log, balances) {
  while (log !== null) {
    var event = log.left;
    var from = event[0], to = event[1], amount = event[2];
    if (balances[from] >= amount) {
      balances[from] = balances[from] - amount;
      balances[to] = balances[to] + amount;
    }
    log = log.right;
  }
  return balances[0] - balances[1] + balances[2];
}

function ledger(seed) {
  var event = configure(function (fee) {
    return function (a, b, cost) { return [a, b, cost + fee]; };
  }, seed);
  var log = null;
  for (var i = 0; i < 120; i++) {
    log = new Pair(event(0, 1, i), log);
    log = new Pair(event(1, 2, seed), log);
    log = new Pair(event(2, 0, 3), log);
  }
  return reconcile(log, [200 + seed, 400, 300 - seed]);
}

function measure(name, run) {
  var sum = 0, state = 17;
  var start = Date.now();
  for (var i = 0; i < iterations; i++) {
    state = (state * 48271) % 2147483647;
    sum += run(state % 97);
  }
  console.log(name, Date.now() - start, sum);
}

var iterations = typeof rounds === "undefined" ? 20000 : rounds;
measure("expressions", expressions);
measure("rebase", rebase);
measure("ledger", ledger);
