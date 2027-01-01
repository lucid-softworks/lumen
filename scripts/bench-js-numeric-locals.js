// Classic script for the standalone shell. Compare the final values across
// tiers before comparing elapsed milliseconds (second column).
function oscillator(n, x, y, u, v, h) {
    for (var i = 0; i < n; ++i) {
        u -= x * h;
        v -= y * h;
        x += u * h;
        y += v * h;
    }
    return [x, y, u, v, i];
}

function filter(n, x, y, weight) {
    for (var i = 0; i < n; ++i) {
        x = x * 0.999999 + weight;
        y += (x - y) * 0.03125;
    }
    return [x, y, i];
}

function mix(n, a, b, c) {
    for (var i = 0; i < n; ++i) {
        a = (a + b) | 0;
        b = (b ^ (c << 5)) | 0;
        c = (c + (a >>> 3)) | 0;
    }
    return [a, b, c, i];
}

function sum(n) {
    var s = 0;
    for (var i = 0; i < n; ++i) s += i * 0.125;
    return [s, i];
}

function measure(fn) {
    for (var k = 0; k < 15; ++k) fn(200, 1, 2, 3, 4, 0.001);
    var start = Date.now();
    var values = fn(20000000, 1, 2, 3, 4, 0.001);
    console.log(fn.name, Date.now() - start, values.join(","));
}
measure(oscillator);
measure(filter);
measure(mix);
measure(sum);
