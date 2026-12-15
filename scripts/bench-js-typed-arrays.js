// Run as a classic script. Optionally prepend fflate's UMD build for a
// third-party compression round trip. Each measurement includes a checksum.
function diffusion(size, steps) {
  var a = new Float64Array(size), b = new Float64Array(size);
  for (var i = 0; i < size; ++i) a[i] = (i * 73 % 199) / 256;
  for (var t = 0; t < steps; ++t) {
    for (var j = 1; j < size - 1; ++j) {
      b[j] = a[j] + 0.125 * (a[j - 1] + a[j + 1] - 2 * a[j]);
    }
    var tmp = a; a = b; b = tmp;
  }
  return checksum(new Uint8Array(a.buffer));
}

function scatter(size, steps) {
  var buffer = new ArrayBuffer(size * 4 + 8);
  var words = new Uint32Array(buffer, 4, size);
  var bytes = new Uint8Array(buffer, 4);
  var state = size;
  for (var t = 0; t < steps; ++t) {
    for (var i = 0; i < size; ++i) {
      state = (1664525 * state + 1013904223) >>> 0;
      var j = state % size;
      words[j] = words[i] ^ state;
      bytes[i * 4 + (state >>> 30)] ^= state >>> 16;
    }
  }
  return checksum(bytes);
}

function checksum(bytes) {
  var hash = 0;
  for (var i = 0; i < bytes.length; ++i) hash = ((hash * 31) ^ bytes[i]) | 0;
  return hash;
}

function compress(size, steps) {
  var data = new Uint8Array(size);
  for (var i = 0; i < size; ++i) data[i] = (i * i ^ (i >>> 7)) & 255;
  var result = 0;
  for (var j = 0; j < steps; ++j) {
    data[j] ^= j;
    var packed = fflate.deflateSync(data);
    var copy = fflate.inflateSync(packed);
    if (copy.length !== data.length) throw Error("length");
    for (var k = 0; k < size; ++k) if (copy[k] !== data[k]) throw Error("byte");
    result = (result + checksum(packed)) | 0;
  }
  return result;
}

function measure(name, fn, sizes, steps) {
  for (var i = 0; i < sizes.length; ++i) {
    var start = Date.now();
    var result = fn(sizes[i], steps);
    console.log(name, sizes[i], result, Date.now() - start);
  }
}

measure("diffusion", diffusion, [2049, 8191], 128);
measure("scatter", scatter, [32771, 131072], 8);
if (typeof fflate !== "undefined") measure("fflate", compress, [16381, 65536], 6);

// A non-linear 1D diffusion step. Limit slopes at extrema, keep both
// boundary points fixed and swap the views between sweeps.
var field, output;
function magnitude(x) { if (x < 0) return 0 - x; return x; }
function sweep(n) {
  var i = 1;
  while (true) {
    var x = field[i];
    var left = x - field[i - 1];
    var right = field[i + 1] - x;
    var slope = right;
    if (magnitude(left) < magnitude(right)) slope = left;
    if (left * right <= 0) slope = 0;
    output[i] = x + (right - left) * 0.1 - slope * 0.05;
    i = (i + 1) | 0;
    if (i >= n) break;
  }
}
function limitedDiffusion(size, steps) {
  field = new Float64Array(size);
  output = new Float64Array(size);
  for (var i = 1; i < size - 1; ++i) field[i] = (i * 139 % 269) / 128;
  for (var t = 0; t < steps; ++t) {
    sweep(size - 1);
    var tmp = output; output = field; field = tmp;
  }
  return checksum(new Uint8Array(field.buffer));
}
measure("limited", limitedDiffusion, [1021, 4093], 256);

// Integer transport on a one-dimensional grid with variable permeability.
// The source and destination swap on each step. Boundaries stay at zero.
var density, nextDensity, permeability;
function transportStep(limit) {
  var i = 1;
  while (true) {
    var current = density[i];
    var left = (density[i - 1] - current) | 0;
    var right = (density[i + 1] - current) | 0;
    var delta = (left >> permeability[i]) + (right >> permeability[i + 1]);
    var amount = (current + delta) | 0;
    if (amount < 0) amount = 0;
    if (amount > 65535) amount = 65535;
    nextDensity[i] = amount;
    i = (i + 1) | 0;
    if (i >= limit) break;
  }
}
function transport(n, steps) {
  density = new Int32Array(n);
  nextDensity = new Int32Array(n);
  permeability = new Uint8Array(n);
  for (var i = 1; i < n - 1; ++i) {
    density[i] = (i * 15731) & 65535;
    permeability[i] = 2 + (i % 4);
  }
  permeability[n - 1] = 2;
  for (var t = 0; t < steps; ++t) {
    transportStep(n - 1);
    var tmp = density; density = nextDensity; nextDensity = tmp;
  }
  return checksum(new Uint8Array(density.buffer));
}
measure("transport", transport, [1031, 4133], 256);

// Convert signed samples to offset binary and apply a position mask.
var samplesIn, samplesOut;
function encodeSamples(bytes) {
  for (var i = 0; i < bytes / 2; ++i) samplesOut[i] = (samplesIn[i] + 32768) ^ i;
}
function audioFrames(n, count) {
  samplesIn = new Int16Array(n);
  samplesOut = new Uint16Array(n);
  for (var i = 0; i < n; ++i) samplesIn[i] = (i * 881) ^ (i >> 4);
  var hash = 0;
  for (var j = 0; j < count; ++j) {
    samplesIn[j % n] ^= j;
    encodeSamples(n * 2);
    hash = (hash + samplesOut[j % n]) | 0;
  }
  return hash ^ checksum(new Uint8Array(samplesOut.buffer));
}
measure("audio", audioFrames, [8191, 32768], 256);
