import assert from "node:assert/strict";
import querystring from "node:querystring";

const ignored = {
  toString() {
    throw new Error("querystring.stringify must not coerce unsupported values");
  },
};
assert.equal(
  querystring.stringify({
    object: ignored, nan: NaN, infinite: Infinity, negative: -Infinity,
    symbol: Symbol("x"), nil: null, unset: undefined, function: () => 1,
  }),
  "object=&nan=&infinite=&negative=&symbol=&nil=&unset=&function=",
);
assert.equal(
  querystring.stringify({ list: ["a b", 2, true, false, 5n, NaN, ignored, [1], null, undefined, Symbol("x")] }),
  "list=a%20b&list=2&list=true&list=false&list=5&list=&list=&list=&list=&list=&list=",
);
assert.equal(querystring.stringify({ empty: [], "x+y": -0, n: 1e21 }, ";", ":"), "x%2By:0;n:1e%2B21");
