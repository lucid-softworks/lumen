function same(actual, expected, label) {
    if (!Object.is(actual, expected)) {
        throw new Error(label + ": got " + String(actual) + ", expected " + String(expected));
    }
}
function rejects(fn, expected, label) {
    let got;
    try { fn(); } catch (error) { got = error.name; }
    same(got, expected, label);
}

function checkBuffer(buffer) {
    const bytes = new Uint8Array(buffer);
    const view = new DataView(buffer, 1, 12);
    const check = (kind, width, value, reversed, bigValue, littleValue) => {
        view["set" + kind](1, value, true);
        same(view["get" + kind](1, true), value, kind + " little endian");
        same(view["get" + kind](1, false), reversed, kind + " reversed");
        same(view["get" + kind](1, true), value, kind + " reversed read preserves bytes");
        view["set" + kind](1, bigValue, false);
        same(view["get" + kind](1), bigValue, kind + " big endian");
        same(view["get" + kind](1, true), littleValue, kind + " reverse big");
        same(bytes[0], 0, kind + " outside view before");
        same(bytes[13], 0, kind + " outside view after");
        rejects(() => view["get" + kind](13 - width), "RangeError", kind + " bounds");
    };
    check("Uint8", 1, 0x81, 0x81, 0xfe, 0xfe);
    check("Int8", 1, -128, -128, -2, -2);
    check("Uint16", 2, 0x1234, 0x3412, 0x0123, 0x2301);
    check("Int16", 2, -32767, 384, 384, -32767);
    check("Uint32", 4, 0x12345678, 0x78563412, 0xFEDCBA98, 0x98BADCFE);
    check("Int32", 4, -2147483647, 16777344, 16777344, -2147483647);
    view.setFloat16(1, 1.5, true);
    same(bytes[2], 0, "half low");
    same(bytes[3], 0x3e, "half high");
    same(view.getFloat16(1, true), 1.5, "half read");
    view.setFloat16(1, -0);
    same(view.getFloat16(1), -0, "half negative zero");
    view.setFloat32(1, -0, true);
    same(view.getFloat32(1, true), -0, "single negative zero");
    same(view.getUint32(1, true), 0x80000000, "single sign bits");
    view.setFloat32(1, Infinity);
    same(view.getFloat32(1), Infinity, "single infinity");
    view.setFloat64(1, -Infinity, true);
    same(view.getFloat64(1, true), -Infinity, "double infinity");
    view.setFloat64(1, NaN);
    same(view.getFloat64(1), NaN, "double NaN");
    check("BigUint64", 8, 0x0123456789abcdefn, 0xefcdab8967452301n,
        0xfedcba9876543210n, 0x1032547698badcfen);
    check("BigInt64", 8, -9223372036854775807n, 0x0100000000000080n,
        0x0100000000000080n, -9223372036854775807n);
    view.setBigUint64(1, 0x10000000000000001n);
    same(view.getBigUint64(1), 1n, "BigInt wraps");
    view.setBigInt64(1, -1n, true);
    same(view.getBigUint64(1, true), 0xffffffffffffffffn, "BigInt sign bits");
    rejects(() => view.getBigUint64(5), "RangeError", "bigint bounds");
    rejects(() => view.setBigInt64(5, 1n), "RangeError", "bigint write bounds");
}

checkBuffer(new ArrayBuffer(16));
checkBuffer(new SharedArrayBuffer(16));
const rab = new ArrayBuffer(16, {maxByteLength: 32});
const tracked = new DataView(rab, 1);
const fixed = new DataView(rab, 1, 12);
tracked.setUint32(1, 42, true);
same(fixed.getUint32(1, true), 42, "fixed aliases tracked");
rab.resize(8);
rejects(() => fixed.getUint8(0), "TypeError", "fixed out of bounds");
same(tracked.getUint32(1, true), 42, "tracking shrink");
rab.resize(16);
same(fixed.getUint32(1, true), 42, "fixed regrowth");
rejects(() => tracked.getUint32({valueOf() {rab.resize(2); return 1;}}, true), "RangeError", "offset coercion shrinks buffer");
rab.resize(16);
rejects(() => fixed.getUint32({valueOf() {rab.resize(2); return 1;}}, true), "TypeError", "offset coercion invalidates fixed view");
rab.resize(16);
rejects(() => tracked.getBigUint64({valueOf() {rab.transfer(); return 0;}}, true), "TypeError", "bigint read detached by offset coercion");

const sab = new SharedArrayBuffer(4, {maxByteLength: 16});
const grow = new DataView(sab, 1);
sab.grow(16);
grow.setBigUint64(3, 0x123456789abcdefn, true);
same(grow.getBigUint64(3, true), 0x123456789abcdefn, "grown shared read");
same(new DataView(sab).getUint32(4, true), 0x89abcdef, "grown shared alias");
"passed";
