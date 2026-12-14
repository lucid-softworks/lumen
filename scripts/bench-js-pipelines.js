// Integer array pipelines. Prepend "var rounds=..., seed=...;" to vary
// duration and input. Each pass consumes the previous pass's output.
if (typeof rounds === "undefined") var rounds = 20000;
if (typeof seed === "undefined") var seed = 771;
function randomByte() {
  seed = (seed * 1664525 + 1013904223) >>> 0;
  return seed >>> 24;
}

function Pixels() {}
Pixels.prototype.gray = function (a, b, i, n) {
  var end = i + n, sum = 0;
  while (i < end) {
    var pixel = a[i];
    var red = (pixel >> 16) & 255, green = (pixel >> 8) & 255, blue = pixel & 255;
    var y = (red * 77 + green * 150 + blue * 29 + 128) >> 8;
    b[i] = y;
    sum += y;
    ++i;
  }
  return sum;
};
Pixels.prototype.rows = function (a, b, totals, n) {
  for (var i = 0; i < n; ++i) totals[i] = this.gray(a, b, i * n, n);
};
Pixels.prototype.tint = function (a, b, totals, n) {
  for (var i = 0; i < n; ++i) {
    for (var j = 0; j < n; ++j) {
      var k = i * n + j;
      a[k] = (b[k] << 16) | ((totals[i] & 255) << 8) | j;
    }
  }
};
Pixels.prototype.run = function (a, b, t, n) {
  this.rows(a, b, t, n);
  this.tint(a, b, t, n);
};

function Packet() {}
Packet.prototype.encode = function (a, b, pos, n) {
  var last = 0, x = 0, y = 0;
  for (var j = 0; j < n; ++j) {
    var v = a[pos + j];
    var d = v - last;
    var z = ((d << 1) ^ (d >> 31)) & 511;
    b[pos + j] = z;
    x = (x + z) & 255;
    y = (y + x) & 255;
    last = v;
  }
  return x | (y << 8);
};
Packet.prototype.blocks = function (a, b, t, n) {
  for (var i = 0; i < n; ++i) t[i] = this.encode(a, b, i * n, n);
};
Packet.prototype.rotate = function (a, b, t, n) {
  for (var i = 0; i < n; ++i) {
    var prev = t[i];
    for (var j = 0; j < n; ++j) {
      var k = i * n + j;
      a[k] = (prev ^ b[k]) & 255;
      prev = b[k];
    }
  }
};
Packet.prototype.run = function (a, b, t, n) {
  this.blocks(a, b, t, n);
  this.rotate(a, b, t, n);
};

function Filter() {}
Filter.prototype.smooth = function (a, b, pos, n) {
  var u = 0, v = 0, w = 0, energy = 0;
  for (var j = 0; j < n; ++j) {
    var x = a[pos + j];
    var avg = (u + 3 * v + 3 * w + x + 4) >> 3;
    b[pos + j] = avg;
    var diff = x - avg;
    energy += diff * diff;
    u = v;
    v = w;
    w = x;
  }
  return energy;
};
Filter.prototype.samples = function (a, b, t, n) {
  for (var i = 0; i < n; ++i) t[i] = this.smooth(a, b, i * n, n);
};
Filter.prototype.feedback = function (a, b, t, n) {
  for (var i = 0; i < n; ++i) {
    var gain = 1 + (t[i] & 3);
    for (var j = 0; j < n; ++j) {
      var k = i * n + j;
      a[k] = (a[k] + gain * b[k]) & 255;
    }
  }
};
Filter.prototype.run = function (a, b, t, n) {
  this.samples(a, b, t, n);
  this.feedback(a, b, t, n);
};

function measure(name, pipeline, n) {
  var a = new Array(n * n).fill(0), b = new Array(n * n).fill(0), t = new Array(n).fill(0);
  for (var i = 0; i < n * n; ++i) {
    a[i] = name === "pixels" ? (randomByte() << 16) | (randomByte() << 8) | randomByte() : randomByte();
  }
  var start = Date.now();
  for (i = 0; i < rounds; ++i) pipeline.run(a, b, t, n);
  console.log(name, Date.now() - start, a.join(), b.join(), t.join());
}
measure("pixels", new Pixels(), 16);
measure("packet", new Packet(), 13);
measure("filter", new Filter(), 19);

// Exercise warmed sites with different number representations, aliases,
// and a getter that can observe and change the source during the read.
function boundaries() {
  var p = new Packet(), a = new Array(9).fill(0), b = new Array(9).fill(0);
  var t = new Array(3).fill(0), log = [];
  for (var i = 0; i < 300; ++i) p.run(a, b, t, 3);
  a[0] = -0;
  a[1] = 1.75;
  a[2] = -2147483648;
  a[3] = 4294967295;
  a[4] = 9007199254740991;
  a[5] = NaN;
  a[6] = Infinity;
  p.run(a, a, t, 3);
  log.push(a.join(), t.join());
  Object.defineProperty(a, 4, {
    configurable: true,
    get: function () { log.push(b[3]); a[5] = -7; return 12; },
    set: function (v) { log.push(v); }
  });
  p.run(a, b, t, 3);
  log.push(b.join(), t.join());
  console.log("guards", 0, log.join("/"));
}
boundaries();
