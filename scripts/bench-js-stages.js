// Seed and round count come from check-js-pipelines.mjs. Warm the stages
// independently first, as when an application composes existing utilities.
function Raster() { this.red = 76; this.green = 75; this.blue = 29; this.mask = 65535; }
Raster.prototype.unpack = function (src, tmp, n) {
  for (var y = 0; y < n; ++y) {
    for (var x = 0; x < n; ++x) {
      var i = y * n + x, v = src[i];
      tmp[i] = (((v >> 11) & 31) * this.red + ((v >> 5) & 63) * this.green + (v & 31) * this.blue) >> 5;
    }
  }
};
Raster.prototype.edges = function (src, tmp, n) {
  for (var y = 1; y < n; ++y) {
    for (var x = 1; x < n; ++x) {
      var k = y * n + x, h = tmp[k] - tmp[k - 1], v = tmp[k] - tmp[k - n];
      src[k] = (h * h + v * v) & this.mask;
    }
  }
};
Raster.prototype.run = function (a, b, n) {
  this.unpack(a, b, n);
  this.edges(a, b, n);
};

function Archive() { this.initial = seed & 255; }
Archive.prototype.pack = function (src, tmp, n) {
  for (var i = 0; i < n; ++i) {
    var last = this.initial;
    for (var j = 0; j < n; ++j) {
      var k = i * n + j, delta = src[k] - last;
      tmp[k] = (delta << 1) ^ (delta >> 31);
      last = src[k];
    }
  }
};
Archive.prototype.restore = function (src, tmp, n) {
  for (var i = 0; i < n; ++i) {
    var last = this.initial;
    for (var j = 0; j < n; ++j) {
      var k = i * n + j, u = tmp[k];
      last += (u >> 1) ^ (0 - (u & 1));
      src[k] = last;
    }
  }
};
Archive.prototype.run = function (a, b, n) {
  this.pack(a, b, n);
  this.restore(a, b, n);
};

function Matrix() { this.mask = 255; this.scale = 8; }
Matrix.prototype.transpose = function (a, b, n) {
  for (var i = 0; i < n; ++i)
    for (var j = 0; j < n; ++j) b[j * n + i] = a[i * n + j] & this.mask;
};
Matrix.prototype.apply = function (a, b, n) {
  for (var i = 0; i < n; ++i)
    for (var j = 0; j < n; ++j) {
      var sum = 0;
      for (var k = 0; k < n; ++k) sum += b[i * n + k] * b[j * n + k];
      a[i * n + j] = (sum >> this.scale) & this.mask;
    }
};
Matrix.prototype.run = function (a, b, n) {
  this.transpose(a, b, n);
  this.apply(a, b, n);
};

function exercise(label, obj, first, second, n) {
  var a = new Array(n * n).fill(0), b = new Array(n * n).fill(0);
  for (var i = 0; i < a.length; ++i) {
    seed = (1664525 * seed + 1013904223) >>> 0;
    a[i] = seed >> 16;
  }
  for (i = 0; i < 100; ++i) {
    obj[first](a, b, n);
    obj[second](a, b, n);
  }
  var now = Date.now();
  for (i = 0; i < rounds; ++i) obj.run(a, b, n);
  console.log(label, Date.now() - now, a.join(), b.join());
  var calls = 0;
  a[0] = -0;
  a[1] = 4294967297;
  a[2] = { valueOf: function () { ++calls; return -2.75; } };
  obj.run(a, b, n);
  console.log(label + "-fallback", 0, calls, a.join(), b.join());
}
exercise("rgb565", new Raster(), "unpack", "edges", 11 + (seed & 3));
exercise("delta", new Archive(), "pack", "restore", 12 + (seed & 3));
exercise("gram", new Matrix(), "transpose", "apply", 5 + (seed & 3));

// Use fresh outputs after the call sites have warmed. Observe both the
// array's contents and all coercions, including exceptional shift counts.
function shiftChecks() {
  var m = new Matrix(), a = [1, 2, 3, 4], b = [], log = [];
  for (var i = 0; i < 300; ++i) m.run(a, b, 2);
  var counts = [-1, 0, 31, 32, 33, 1.9, 4294967297, NaN, "3",
    { valueOf: function () { log.push("shift"); return 2; } }];
  for (i = 0; i < counts.length; ++i) {
    m.scale = counts[i];
    a = [13, 234, 35, 127];
    b = [];
    m.run(a, b, 2);
    log.push(a.join(), b.join());
  }
  var token = {};
  m.scale = { valueOf: function () { throw token; } };
  b = [];
  try { m.run(a, b, 2); } catch (e) { log.push(e === token, b.join()); }
  console.log("shifts", 0, log.join("/"));
}
shiftChecks();
