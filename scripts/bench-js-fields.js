// Run as a script. For the fourth workload prepend "var module = {};" and
// the unmodified victor@1.1.0 index.js. Define iterations for timing runs.
function Sample(x, y) { this.x = x; this.y = y; }
function Gravity(a, b) { this.a = a; this.b = b; }
Gravity.prototype.force = function (x, y, body) {
  var dx = body.x - x, dy = body.y - y;
  var r2 = dx * dx + dy * dy + body.soft;
  var scale = body.mass / (r2 * Math.sqrt(r2));
  return new Sample(dx * scale, dy * scale);
};
Gravity.prototype.at = function (x, y) {
  var a = this.force(x, y, this.a), b = this.force(x, y, this.b);
  return new Sample(a.x + b.x, a.y + b.y);
};

function Lens() {}
Lens.prototype.map = function (x, y, k) {
  var scale = 1 + k * (x * x + y * y);
  return new Sample(x * scale, y * scale);
};
function Surface() {}
Surface.prototype.height = function (x, y) {
  var h = x * x - y * y;
  return Math.sqrt(h * h + 1) - x * y;
};

function gravity(field, n, step) {
  var out = new Array(n * n * 2), p = 0;
  for (var j = 0; j < n; j++) {
    for (var i = 0; i < n; i++) {
      var v = field.at(i * step, j * step);
      out[p++] = v.x;
      out[p++] = v.y;
    }
  }
  return out;
}
function warp(lens, w, h, k) {
  var out = new Array(w * h * 2), p = 0;
  for (var y = 0; y < h; y++) {
    for (var x = 0; x < w; x++) {
      var uv = lens.map(x / w - 0.5, y / h - 0.5, k);
      out[p++] = uv.x * w;
      out[p++] = uv.y * h;
    }
  }
  return out;
}
function normals(surface, size, delta) {
  var out = new Array(size * size * 3), p = 0;
  for (var row = 0; row < size; row++) {
    for (var col = 0; col < size; col++) {
      var x = col * delta, y = row * delta;
      var a = surface.height(x + delta, y) - surface.height(x - delta, y);
      var b = surface.height(x, y + delta) - surface.height(x, y - delta);
      var c = 2 * delta, length = Math.sqrt(a * a + b * b + c * c);
      out[p++] = -a / length;
      out[p++] = -b / length;
      out[p++] = c / length;
    }
  }
  return out;
}
function distances(origin, rows, cols, spacing) {
  var out = new Array(rows * cols), p = 0;
  for (var r = 0; r < rows; r++) {
    for (var c = 0; c < cols; c++) {
      out[p++] = origin.distance(new Sample(c * spacing, r * spacing));
    }
  }
  return out;
}

var log = typeof print === "function" ? print : console.log;
var count = typeof iterations === "number" ? iterations : 12;
var seed = typeof inputSeed === "number" ? inputSeed : 197;
function next() {
  seed = (seed * 16807) % 2147483647;
  return seed / 2147483647;
}
// JSON alone collapses signed zeros and non-finite numbers. Check holes too.
function dump(values) {
  for (var i = 0; i < values.length; i++) {
    if (!Object.prototype.hasOwnProperty.call(values, i)) throw Error("missing element " + i);
    var value = values[i];
    if (typeof value !== "number") throw Error("non-numeric element " + i);
    if (value === 0 && 1 / value < 0) values[i] = "-0";
    else if (!isFinite(value)) values[i] = String(value);
  }
  log(JSON.stringify(values));
}
function measure(name, run) {
  var result, start;
  for (var j = -12; j < count; j++) {
    if (j === 0) start = Date.now();
    result = run(next());
    if (count <= 20 && j >= 0) dump(result);
  }
  if (count > 20) log(name + " " + (Date.now() - start) + " " + result.length);
}
var field = new Gravity({ x: 3, y: 4, mass: 2, soft: 0.1 },
                        { x: 2, y: 1, mass: -1, soft: 0.01 });
var lens = new Lens(), surface = new Surface();
measure("gravity", function (s) { field.a.mass = s; return gravity(field, 18, s); });
measure("warp", function (s) { return warp(lens, 31, 17, s - 0.5); });
measure("normals", function (s) { return normals(surface, 16, s); });
if (typeof Victor === "function") {
  var origin = new Victor(1, 2);
  measure("victor", function (s) { origin.x = s; return distances(origin, 13, 29, s); });
}
if (count <= 20) {
  lens.map = function (x, y) { return new Sample(y, -x); };
  dump(warp(lens, 7, 3, -1));
  dump(normals(surface, 5, 0));
  dump(gravity(field, 3, 1e100));
}
