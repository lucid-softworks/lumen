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
