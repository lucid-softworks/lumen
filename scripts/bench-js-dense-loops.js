// Run as a classic script. Each case consumes fresh runtime data and
// returns the complete result for comparisons with the interpreter.
function movingAverage(samples, out, weights, size, radius) {
    for (var i = 0; i < size; i++) {
        var sum = 0;
        for (var j = 0 - radius; j <= radius; j++) {
            if (i + j < 0 || i + j >= size) continue;
            sum += samples[i + j] * weights[Math.abs(j)];
        }
        out[i] = sum;
    }
}

function project(features, rows, out, count, dimensions) {
    for (var i = 0; i < count; i++) {
        var score = 0;
        for (var j = 0; j < dimensions; j++) {
            score += rows[i][j] * features[j];
        }
        out[i] = score;
    }
}

function energy(samples, bands, frames, bins) {
    for (var i = 0; i < frames; i++) {
        var total = 0;
        for (var j = 0; j < bins; j++) {
            total += samples[i * bins + j] * samples[i * bins + j];
        }
        bands[i] = total / bins;
    }
}

function runDenseLoops() {
    var seed = 19;
    function values(n) {
        var a = [];
        for (var k = 0; k < n; k++) {
            seed = (seed * 16807) % 2147483647;
            a.push((seed % 4096 - 2048) / 4096);
        }
        return a;
    }
    function bench(fn, args, output, repetitions) {
        var start = Date.now();
        for (var rep = 0; rep < repetitions; rep++) fn.apply(null, args);
        console.log(fn.name, Date.now() - start);
        var buffer = new Float64Array(output).buffer;
        console.log(new Uint32Array(buffer).join(","));
    }
    for (var size of [73, 151]) {
        var out = values(size);
        var signal = values(size);
        var width = size + 15;
        var rows = [];
        for (var i = 0; i < size; i++) rows.push(values(width));
        bench(movingAverage, [signal, out, values(size), size, size - 6], out, 50);
        bench(project, [values(width), rows, out, size, width], out, 50);
        bench(energy, [values(size * width), out, size, width], out, 50);
    }
}
runDenseLoops();
