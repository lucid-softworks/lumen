// Run as a script with Node or the Lumen shell. Override payloadSeed and
// payloadRounds in a preceding script for differential and short runs.
(function (seed, rounds) {
  function random() {
    seed = (seed * 1664525 + 1013904223) >>> 0;
    return seed;
  }
  function measure(name, run) {
    var start = Date.now();
    var result = run();
    console.log(name, Date.now() - start, result);
  }

  // Recompute access masks across a mutable department hierarchy.
  function department(depth) {
    var node = {allow: random(), deny: random(), children: []};
    if (depth) {
      for (var i = 0; i < 3; i++) node.children.push(department(depth - 1));
    }
    return node;
  }
  function inherit(parent, node) {
    return (parent | node.allow) & (node.deny ^ -1);
  }
  function audit(node, parent) {
    var mask = inherit(parent, node), total = mask;
    for (var i = 0; i < node.children.length; i++)
      total += audit(node.children[i], mask);
    return total;
  }
  measure('permissions', function () {
    var root = department(5), total = 0;
    var retained = root.children[1];
    for (var r = 0; r < rounds; r++) {
      var other = random() % 3;
      root.children.push(root.children.shift());
      retained.allow = random();
      root.children[other].deny = random();
      total += audit(root, 0);
    }
    if (root.children.indexOf(retained) < 0) throw Error('lost department');
    return total;
  });

  // Tint packed pixel tiles. Multiple views can refer to one backing tile.
  function blend(a, b) {
    return (((a & 0xfefefe) + (b & 0xfefefe)) >>> 1) | 0xff000000;
  }
  measure('tiles', function () {
    var views = [], tile = [], total = 0;
    for (var i = 0; i < 32; i++) {
      if (i % 4 === 0) {
        tile = [];
        for (var j = 0; j < 256; j++) tile.push(random());
      }
      views.push({pixels: tile});
    }
    for (var r = 0; r < rounds; r++) {
      var index = random() % views.length, tint = random();
      var pixels = views[index].pixels;
      for (var k = 0; k < pixels.length; k++)
        pixels[k] = blend(pixels[k], tint);
      total += views[index ^ 1].pixels[r & 255];
    }
    return total;
  });

  // Evict cached documents and fingerprint their UTF-16 contents.
  function update(code, unit) {
    return ((code << 5) - code + unit) ^ (code >>> 13);
  }
  measure('documents', function () {
    var cache = [], total = 0;
    for (var i = 0; i < 64; i++) cache.push({text: 'draft ' + random()});
    for (var r = 0; r < rounds; r++) {
      var slot = random() % cache.length, old = cache[slot];
      cache[slot] = {text: (r % 7 ? 'revision ' : '変更😀') + random()};
      var code = 0;
      for (var j = 0; j < cache.length; j++) {
        var text = cache[j].text;
        for (var k = 0; k < text.length; k++)
          code = update(code, text.charCodeAt(k));
      }
      total += code ^ old.text.length;
    }
    return total;
  });
})(typeof payloadSeed === 'undefined' ? 92317 : payloadSeed,
   typeof payloadRounds === 'undefined' ? 3000 : payloadRounds);

// Optionally prepend "var exports = {};" and Yallist 5's CommonJS source.
if (typeof exports !== 'undefined' && exports.Yallist) {
  (function (rounds) {
    function age(priority, ticks) {
      return ((priority * 7 + ticks) >>> 3) & 65535;
    }
    var list = new exports.Yallist();
    for (var i = 0; i < 300; i++) list.push({priority: i * i});
    var first = list.head, start = Date.now(), total = 0;
    for (var r = 0; r < rounds; r++) {
      list.pushNode(list.head);
      for (var n = list.head; n; n = n.next) {
        n.value.priority = age(n.value.priority, r);
        total += n.value.priority;
      }
    }
    if (first.list !== list || list.length !== 300) throw Error('lost job');
    console.log('yallist', Date.now() - start, total, first.value.priority);
  })(typeof payloadRounds === 'undefined' ? 3000 : payloadRounds);
}
