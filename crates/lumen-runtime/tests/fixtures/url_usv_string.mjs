import assert from "node:assert/strict";
import { fileURLToPath, pathToFileURL } from "node:url";

const high = "\ud800", low = "\udfff", replacement = "\ufffd";
const astral = "\ud83d\ude00";
const privateUse = "\u{10ffff}";
const mixed = high + astral + low + privateUse + "é";
const scalar = replacement + astral + replacement + privateUse + "é";
const encoded = "%EF%BF%BD%F0%9F%98%80%EF%BF%BD%F4%8F%BF%BF%C3%A9";
const root = "http://e.com/";

assert.equal(new URL(root + high).href, root + "%EF%BF%BD");
assert.equal(new URL(root + "?" + high).href, root + "?%EF%BF%BD");
assert.equal(new URL(root + "#" + low).href, root + "#%EF%BF%BD");
assert.equal(new Request(root + high).url, root + "%EF%BF%BD");
assert.equal(new URL(root + mixed).href, root + encoded);
assert.equal(new URL("x", root + mixed + "/").href, root + encoded + "/x");
assert.equal(new URL("foo://h/" + mixed).href, "foo://h/" + encoded);
assert.equal(URL.parse(root + mixed).href, root + encoded);
assert.equal(URL.canParse(root + mixed), true);
assert.equal(URL.canParse("relative"), false);
assert.equal(URL.parse("relative"), null);
assert.equal(new URL(root + astral).href, root + "%F0%9F%98%80");
assert.equal(new URL(root + privateUse).href, root + "%F4%8F%BF%BF");

// File URLs retain raw scalar components internally instead of percent-encoding them.
for (const ch of ["\u{10f7ff}", "\u{10f800}", "\u{10fc00}", "\u{10ffff}"]) {
    const file = process.platform === "win32" ? "C:\\tmp\\" + ch : "/tmp/" + ch;
    const u = pathToFileURL(file);
    assert.equal(fileURLToPath(u), file);
    u.hash = "next";
    assert.equal(fileURLToPath(u), file);
    const q = new URL("file:///tmp/x?a=" + ch);
    assert.equal(q.searchParams.get("a"), ch);
    q.hash = "next";
    assert.equal(q.searchParams.get("a"), ch);
}

let u = new URL(root);
const linked = u.searchParams;
u.href = root + mixed;
assert.equal(u.href, root + encoded);
u.pathname = "/" + mixed;
assert.equal(u.pathname, "/" + encoded);
u.search = "?x=" + mixed;
assert.equal(u.search, "?x=" + encoded);
assert.equal(linked.get("x"), scalar);
u.hash = low + astral;
assert.equal(u.hash, "#%EF%BF%BD%F0%9F%98%80");
u.username = mixed;
u.password = mixed;
assert.equal(u.username, encoded);
assert.equal(u.password, encoded);
assert.equal(u.searchParams, linked);
linked.set(high, mixed);
assert.equal(linked.get(low), scalar);
assert.ok(u.search.includes("%EF%BF%BD=" + encoded));

const cases = [
    "a=" + mixed,
    {a: mixed},
    [["a", mixed]],
    new Map([["a", mixed]]),
];
for (const init of cases) {
    const p = new URLSearchParams(init);
    assert.equal(p.get("a"), scalar);
    assert.equal(String(p), "a=" + encoded);
    assert.equal(new URLSearchParams(p).get("a"), scalar);
}
const record = new URLSearchParams({a: "1", [high]: "first", b: "2", [low]: "last"});
assert.equal(String(record), "a=1&%EF%BF%BD=last&b=2");
const sequence = new URLSearchParams([[high, "first"], [low, "last"]]);
assert.equal(String(sequence), "%EF%BF%BD=first&%EF%BF%BD=last");
assert.deepEqual(sequence.getAll(high), ["first", "last"]);
assert.equal(sequence.has(low, "last"), true);
sequence.delete(high, "first");
assert.equal(sequence.get(low), "last");
sequence.set(low, mixed);
assert.equal(sequence.has(high, mixed), true);
assert.deepEqual([...sequence], [[replacement, scalar]]);
sequence.append(mixed, high);
assert.equal(sequence.get(scalar), replacement);
sequence.delete(low, mixed);
assert.equal(sequence.has(high), false);
sequence.delete(mixed);
assert.equal(sequence.size, 0);

// Coercions happen once and in argument order, even when values become equal.
const calls = [];
const key = {toString() { calls.push("key"); return high; }};
const val = {toString() { calls.push("value"); return mixed; }};
const p = new URLSearchParams();
p.append(key, val);
assert.deepEqual(calls, ["key", "value"]);
assert.equal(p.get(low), scalar);
let source = "before";
function* pair() {
    yield {toString() { return source + high; }};
    source = "after";
    yield low;
}
assert.equal(String(new URLSearchParams([pair()])), "before%EF%BF%BD=%EF%BF%BD");
let urlCalls = [];
assert.equal(new URL(
    {toString() { urlCalls.push("input"); return mixed; }},
    {toString() { urlCalls.push("base"); return root; }},
).href, root + encoded);
assert.deepEqual(urlCalls, ["input", "base"]);
const failure = new Error("conversion");
const throws = {toString() { throw failure; }};
for (const f of [
    () => new URL(throws), () => URL.parse(throws), () => URL.canParse(throws),
    () => new URLSearchParams([[throws, "x"]]), () => p.set("a", throws),
]) {
    assert.throws(f, error => error === failure);
}
for (const f of [
    () => new URL(Symbol()), () => new URL(root, Symbol()), () => URL.parse(Symbol()),
    () => URL.canParse(Symbol()), () => new Request(Symbol()),
    () => new URLSearchParams(Symbol()), () => new URLSearchParams([[Symbol(), "x"]]),
    () => new URLSearchParams({[Symbol()]: "x"}), () => new URLSearchParams({a: Symbol()}),
    () => p.append("x", Symbol()), () => p.set(Symbol(), "x"), () => p.get(Symbol()),
]) assert.throws(f, TypeError);
assert.equal(String(p), "%EF%BF%BD=" + encoded);
