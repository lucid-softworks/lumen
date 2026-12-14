// Prepend var rounds, seed and kind (0 = image, 1 = grid, 2 = audio).
// For real spectra, prepend var module = {}; and fft.js 4.0.4 lib/fft.js.
// The FFT runs once during setup. The floor persists across passes.
if (typeof rounds === "undefined") var rounds = 1200;
if (typeof seed === "undefined") var seed = 1729;
if (typeof kind === "undefined") var kind = 0;

function noise() {
  seed = (1664525 * seed + 1013904223) >>> 0;
  return (seed >>> 8) / 16777216;
}

// Unsharp mask on interleaved samples, with a one-pixel border.
function sharpen(src, dst, row, width, channels, pitch) {
  for (var x = 0; x < width; ++x) {
    var k = row + x * channels;
    var blurred = (src[k - channels] + src[k + channels] +
                   src[k - pitch] + src[k + pitch]) * 0.25;
    var pixel = src[k] + (src[k] - blurred) * 0.15;
    if (pixel < 0) pixel = 0;
    if (pixel > 1) pixel = 1;
    dst[k] = pixel;
  }
}

// In-place relaxation on a padded grid with spatially varying conductivity.
function relax(temp, conductivity, row, width, pitch) {
  for (var x = 0; x < width; ++x) {
    var k = row + x;
    var mean = (temp[k - 1] + temp[k + 1] + temp[k - pitch] + temp[k + pitch]) / 4;
    var delta = mean - temp[k];
    temp[k] = temp[k] + conductivity[k] * delta;
  }
}

// Apply an adaptive noise gate to complex FFT bins. Track a running floor.
function gate(spectrum, floor, dst, n) {
  for (var i = 0; i < n; ++i) {
    var j = i * 2, re = spectrum[j], im = spectrum[j + 1];
    var power = re * re + im * im;
    var gain = power / (power + floor[i] + 1e-9);
    floor[i] = floor[i] * 0.98 + power * 0.02;
    dst[j] = re * gain;
    dst[j + 1] = im * gain;
  }
}

var width = 97 + (seed % 37), height = 49 + (seed % 19);
var channels = kind === 0 ? 1 + (seed % 4) : 1;
var pitch = (width + 2) * channels + (seed % 7);
var bins = 8192, size = kind === 2 ? bins * 2 : pitch * (height + 2);
var a = [], b = [], floor = [];
for (var i = 0; i < size; ++i) {
  a.push(noise());
  b.push(noise());
  floor.push(noise());
}
if (kind === 2 && typeof FFT === "function") {
  new FFT(bins).transform(b, a);
  a = b;
  b = new Array(size).fill(0);
}

function run() {
  for (var pass = 0; pass < rounds; ++pass) {
    if (kind === 2) {
      gate(a, floor, b, bins);
    } else {
      for (var y = 1; y <= height; ++y) {
        var row = y * pitch + channels;
        if (kind === 0) sharpen(a, b, row, width, channels, pitch);
        else relax(a, b, row, width, pitch);
      }
    }
    if (kind === 0) {
      var swap = a;
      a = b;
      b = swap;
    }
  }
}
var start = Date.now();
run();
var elapsed = Date.now() - start;
function checksum(data) {
  var hash = 0;
  for (var i = 0; i < data.length; ++i)
    hash = ((hash * 31) + Math.round(data[i] * 1e6)) | 0;
  return hash;
}
console.log(kind, elapsed, checksum(a), checksum(b), checksum(floor));
