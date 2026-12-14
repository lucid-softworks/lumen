// Run with Node or Lumen. Prepend graphRounds and graphSeed to change inputs.
function ledger(seed) {
  var accounts = [], total = 0;
  function post(id, amount) {
    var a = accounts[id];
    a.balance += amount;
    a.entries.push(amount);
    total += a.balance;
  }
  for (var i = 0; i < 16; i++) accounts.push({balance: 0, entries: []});
  var retained = accounts[0];
  for (var j = 0; j < 256; j++) {
    seed = (seed * 1664525 + 1013904223) >>> 0;
    post(seed & 15, seed >> 18);
    post((seed >>> 11) & 15, 0 - (seed >> 18));
  }
  for (var k = 0; k < retained.entries.length; k++) total ^= retained.entries[k];
  return total + retained.balance;
}

function visit(node, mask) {
  mask = (mask & node.allow) | node.grant;
  var sum = mask;
  for (var i = 0; i < node.links.length; i++) sum += visit(node.links[i], mask);
  return sum;
}
function routing(seed) {
  var nodes = [];
  function connect(from, to) {
    nodes[from].links.push(nodes[to]);
  }
  for (var i = 0; i < 63; i++) {
    nodes.push({links: [], allow: seed ^ i, grant: i});
    if (i) connect((i - 1) >> 1, i);
  }
  var kept = nodes[62];
  connect(12, 62);
  var sum = 0;
  for (var j = 0; j < 24; j++) {
    nodes[seed & 31].allow ^= seed;
    kept.grant = seed & 255;
    sum ^= visit(nodes[0], seed);
    seed = (seed * 33 + j) | 0;
  }
  return sum;
}

function hashUnit(h, unit) { return ((h * 31) + unit) | 0; }
function indexText(str) {
  var hash = 0;
  for (var j = 0; j < str.length; j++) hash = hashUnit(hash, str.charCodeAt(j));
  return hash;
}
function cache(seed) {
  var slots = [], misses = 0;
  function fetch(key) {
    var at = key & 15, row = slots[at];
    if (row.key !== key) {
      misses++;
      row = {key: key, hash: indexText('/api/v2/items/' + key + '/metadata')};
      slots[at] = row;
    }
    return row;
  }
  for (var i = 0; i < 16; i++) slots.push({key: -1, hash: 0});
  var first = fetch(seed & 31), result = 0;
  for (var r = 0; r < 320; r++) {
    seed = (seed * 69069 + 17) >>> 0;
    var hit = fetch((seed >>> 8) & 31);
    result ^= hit.hash;
    if (first === hit) result++;
  }
  return (first.hash ^ result) + misses;
}

function measureGraph(name, batch, seed, count) {
  var start = Date.now(), sum = 0;
  for (var i = 0; i < count; i++) sum += batch((seed + i) | 0);
  console.log(name, Date.now() - start, sum);
}
var count = typeof graphRounds === 'number' ? graphRounds : 1000;
var seed = typeof graphSeed === 'number' ? graphSeed : Date.now() | 0;
measureGraph('ledger', ledger, seed, count);
measureGraph('routing', routing, seed, count);
measureGraph('cache', cache, seed, count);
