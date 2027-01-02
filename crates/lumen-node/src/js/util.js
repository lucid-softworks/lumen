// node:util — the slice real-world code uses: inherits, format/formatWithOptions, a practical
// inspect, deprecate, promisify/callbackify, types.*, and the legacy is* predicates. inspect is
// not byte-identical to Node's (that formatter is enormous) but covers the shapes debug output
// and error messages need.

function inherits(ctor, superCtor) {
  if (ctor === undefined || ctor === null) throw codedError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "ctor" argument must be a function');
  if (superCtor === undefined || superCtor === null) throw codedError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "superCtor" argument must be a function');
  if (superCtor.prototype === undefined) throw codedError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "superCtor.prototype" property must not be undefined');
  Object.defineProperty(ctor, "super_", { value: superCtor, writable: true, configurable: true });
  Object.setPrototypeOf(ctor.prototype, superCtor.prototype);
}

// ---- inspect ----------------------------------------------------------------------------------

function inspect(value, opts) {
  const options = normalizeInspectOptions(opts);
  return formatValue(value, options, new Set(), 0);
}
inspect.custom = Symbol.for("nodejs.util.inspect.custom");
inspect.defaultOptions = { depth: 2, maxArrayLength: 100, breakLength: 80 };

function normalizeInspectOptions(opts) {
  return { ...inspect.defaultOptions, showHidden: false, colors: false,
    ...(typeof opts === "boolean" ? {showHidden: opts} : opts || {}) };
}

function formatContainer(open, items, close, options, depth) {
  if (!items.length) return open + close;
  const line = open + " " + items.join(", ") + " " + close;
  if (options.compact !== false && !line.includes("\n") && line.length + depth * 2 <= options.breakLength)
    return line;
  const indent = "  ".repeat(depth);
  const next = "\n" + indent + "  ";
  return open + next + items.join("," + next) + "\n" + indent + close;
}

function propertyLabel(object, key, options) {
  const hidden = options.showHidden && !Object.prototype.propertyIsEnumerable.call(object, key);
  if (typeof key === "symbol") return hidden ? `[${key.toString()}]` : key.toString();
  if (hidden) return `[${key}]`;
  return /^[A-Za-z_$][\w$]*$/.test(key) ? key : quoteString(key);
}

const stringEscapes = { "\b": "\\b", "\t": "\\t", "\n": "\\n", "\f": "\\f", "\r": "\\r", "\\": "\\\\", "'": "\\'" };

// Quote a string with whichever quote it does not contain, keeping it on one line.
function quoteString(value) {
  if (!/[\x00-\x1f'\\\x7f-\x9f]/.test(value)) return `'${value}'`;
  const quote = !value.includes("'") ? "'"
    : !value.includes('"') ? '"'
    : !value.includes("`") && !value.includes("${") ? "`"
    : "'";
  const escaped = value.replace(/[\x00-\x1f'\\\x7f-\x9f]/g, (c) => c === "'" && quote !== "'" ? c
    : stringEscapes[c] || `\\x${c.charCodeAt(0).toString(16).toUpperCase().padStart(2, "0")}`);
  return quote + escaped + quote;
}

const formatNumber = (value) => Object.is(value, -0) ? "-0" : String(value);

// Accessors are described rather than called: printing an object must not run its getters.
function formatProperty(object, key, options, seen, depth) {
  const descriptor = Object.getOwnPropertyDescriptor(object, key);
  if (descriptor && descriptor.get) return descriptor.set ? "[Getter/Setter]" : "[Getter]";
  if (descriptor && descriptor.set) return "[Setter]";
  return formatValue(descriptor ? descriptor.value : object[key], options, seen, depth);
}

// `object[key]` for the parts of an object that inspect() looks at itself, taking an accessor for a missing value.
function dataProperty(object, key) {
  for (let owner = object; owner !== null; owner = Object.getPrototypeOf(owner)) {
    const descriptor = Object.getOwnPropertyDescriptor(owner, key);
    if (descriptor) return descriptor.value;
  }
}

// What a proxy stands for: its innermost target, or null if it has been revoked. Reading through the
// proxy itself would run its traps.
function unwrapProxy(value) {
  for (let target; (target = __node.proxyTarget(value)) !== undefined;) value = target;
  return value;
}

// A class can replace its `name` with something that isn't a string, or with a getter that throws.
function functionName(fn) {
  try {
    const { name } = unwrapProxy(fn);
    return name ? String(name) : "";
  } catch {
    return "";
  }
}

// The name of the nearest class. An accessor called `constructor`, or one that isn't a function, says nothing.
function constructorName(object) {
  for (let owner = object; owner !== null; owner = Object.getPrototypeOf(owner)) {
    const descriptor = Object.getOwnPropertyDescriptor(owner, "constructor");
    const name = descriptor && typeof descriptor.value === "function" && functionName(descriptor.value);
    if (name) return name;
  }
}

const { toString: regExpToString } = RegExp.prototype;
const { getTime: dateGetTime, toISOString: dateToISOString } = Date.prototype;

// Undefined when `value` only inherits from the class, as `Object.create(Date.prototype)` does.
function callBuiltIn(method, value) {
  try {
    return method.call(value);
  } catch {}
}

function formatError(error) {
  const stack = dataProperty(error, "stack");
  if (stack && typeof stack === "string") return stack;
  // Either can be replaced by any value. Converting an object could run its code.
  const [name = "Error", message = ""] = ["name", "message"].map((key) => {
    const value = dataProperty(error, key);
    return value === undefined || Object(value) === value ? undefined : String(value);
  });
  return message ? `${name}: ${message}` : name;
}

// The stack followed by what the program attached to the error, such as `code` and `cause`.
function formatErrorWithProperties(error, options, seen, depth) {
  const text = formatError(error);
  const keys = Reflect.ownKeys(error).filter((key) => {
    const { enumerable, value, get } = Object.getOwnPropertyDescriptor(error, key);
    // The text already shows these, unless the program replaced them with something else.
    if (enumerable && ["name", "message", "stack"].includes(key)) {
      return !get && !(typeof value === "string" && text.includes(value));
    }
    return enumerable || options.showHidden || key === "cause" || (key === "errors" && Array.isArray(value));
  });
  const indented = text.replaceAll("\n", "\n" + "  ".repeat(depth));
  if (keys.length === 0) return indented;
  if (seen.has(error)) return "[Circular *1]";
  if (options.depth !== null && depth > options.depth) return `[${constructorName(error) || "Error"}]`;
  seen.add(error);
  try {
    const items = keys.map((key) => {
      const label = propertyLabel(error, key, { ...options, showHidden: true });
      return `${label}: ${formatProperty(error, key, options, seen, depth + 1)}`;
    });
    return formatContainer(indented + " {", items, "}", options, depth);
  } finally {
    seen.delete(error);
  }
}

// Calls the object's own inspect method, if it has one. Its answer is printed in place of the object
// unless that is the object itself. Undefined when there is nothing to print instead.
function formatCustom(value, original, options, seen, depth) {
  const custom = options.customInspect === false ? undefined : value[inspect.custom];
  // A class's prototype has the method too, but none of the state that it expects.
  if (typeof custom !== "function" || dataProperty(value, "constructor")?.prototype === value) return;
  const remaining = options.depth === null ? null : options.depth - depth;
  const result = custom.call(original, remaining, { stylize: (text) => text, ...options }, inspect);
  if (result === original) return;
  return typeof result === "string" ? result : formatValue(result, options, seen, depth);
}

const isArrayIndex = (key) => String(key >>> 0) === key;

// The entries of an array, up to `limit` items. A run of empty slots counts as one item.
function formatEntries(array, limit, options, seen, depth) {
  const items = [];
  let index = 0;
  let filled; // The indexes that hold something, looked up at the first empty slot.
  let next = 0;
  while (index < array.length && items.length < limit) {
    if (Object.prototype.hasOwnProperty.call(array, index)) {
      items.push(formatProperty(array, index++, options, seen, depth));
      continue;
    }
    filled ??= Object.keys(array).filter(isArrayIndex).map(Number);
    while (filled[next] < index) next++;
    const end = filled[next] < array.length ? filled[next] : array.length;
    items.push(`<${end - index} empty item${end - index > 1 ? "s" : ""}>`);
    index = end;
  }
  const rest = array.length - index;
  if (rest > 0) items.push(`... ${rest} more item${rest > 1 ? "s" : ""}`);
  return items;
}

const mapSizeGetter = Object.getOwnPropertyDescriptor(Map.prototype, "size").get;
const mapEntries = Map.prototype.entries;
const setSizeGetter = Object.getOwnPropertyDescriptor(Set.prototype, "size").get;
const setValues = Set.prototype.values;
const abByteLengthGetter = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, "byteLength").get;
const abDetachedGetter = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, "detached").get;

// Decimal text of a number or BigInt, in groups of three when `numericSeparator` is set.
function formatNumeric(value, numericSeparator) {
  const text = formatNumber(value);
  const suffix = typeof value === "bigint" ? "n" : "";
  const parts = numericSeparator && /^(-?\d+)(?:\.(\d+))?$/.exec(text);
  if (!parts) return text + suffix; // Also NaN, Infinity and exponent notation.
  const integer = parts[1].replace(/\B(?=(?:\d{3})+$)/g, "_");
  const fraction = parts[2] ? "." + parts[2].replace(/\d{3}(?=\d)/g, "$&_") : "";
  return integer + fraction + suffix;
}

const boxedPrototypes = [Number, String, Boolean, Symbol, BigInt].map((type) => type.prototype);

// The built-in class that boxes `primitive`. Asking a box for its tag could run a getter.
function boxedType(primitive) {
  const type = typeof primitive;
  return type === "bigint" ? "BigInt" : type[0].toUpperCase() + type.slice(1);
}

// `[Number: 1]` for a boxed primitive, with the class name when it isn't the built-in one. Undefined for
// anything else, and for a built-in prototype: Number.prototype is a box too, but prints as an object.
function formatBoxed(value, options) {
  const primitive = boxedValue(value);
  if (primitive === undefined || boxedPrototypes.includes(value)) return;
  const type = boxedType(primitive);
  const name = Object.getPrototypeOf(value) === null ? "null prototype" : constructorName(value);
  return `[${type}${name && name !== type ? ` (${name})` : ""}: ${formatValue(primitive, options)}]`;
}

function formatValue(value, options, seen, depth) {
  switch (typeof value) {
    case "string":
      return quoteString(value);
    case "number":
    case "bigint":
      return formatNumeric(value, options.numericSeparator);
    case "boolean":
      return String(value);
    case "undefined":
      return "undefined";
    case "symbol":
      return value.toString();
  }
  if (value === null) return "null";

  const original = value;
  let labels = 0;
  for (let target; (target = __node.proxyTarget(value)) !== undefined; value = target) {
    if (target !== null && !hostProxies.has(value)) labels++;
  }
  if (value !== null) {
    const custom = formatCustom(value, original, options, seen, depth);
    if (custom !== undefined) return custom;
    if (seen.has(value)) return "[Circular *1]";
  }
  const text = value === null ? "<Revoked Proxy>" : formatObject(value, options, seen, depth);
  return "Proxy(".repeat(labels) + text + ")".repeat(labels);
}

function formatObject(value, options, seen, depth) {
  if (typeof value === "function") {
    const name = functionName(value);
    return name ? `[Function: ${name}]` : "[Function (anonymous)]";
  }
  if (value instanceof Error) return formatErrorWithProperties(value, options, seen, depth);
  if (value instanceof RegExp) {
    const text = callBuiltIn(regExpToString, value);
    if (text !== undefined) return text;
  }
  if (value instanceof Date) {
    const time = callBuiltIn(dateGetTime, value);
    if (time !== undefined) return Number.isNaN(time) ? "Invalid Date" : callBuiltIn(dateToISOString, value);
  }
  if (typeof Buffer !== "undefined" && Buffer.isBuffer && Buffer.isBuffer(value)) {
    const hex = [...value.subarray(0, 50)].map((b) => b.toString(16).padStart(2, "0")).join(" ");
    return `<Buffer ${hex}${value.length > 50 ? " ..." : ""}>`;
  }

  const truncated = options.depth !== null && depth > options.depth;
  const nullProto = Object.getPrototypeOf(value) === null;
  const boxed = formatBoxed(value, options);
  if (truncated && !nullProto && boxed === undefined) {
    if (Array.isArray(value)) return "[Array]";
    return `[${constructorName(value) || "Object"}]`;
  }
  seen.add(value);
  try {
    const typedArray = ArrayBuffer.isView(value) && !(value instanceof DataView);
    if (typedArray || Array.isArray(value)) {
      if (truncated) return Array.isArray(value) ? "[Array]" : "[Object]";
      const limit = options.maxArrayLength === null ? Infinity : options.maxArrayLength;
      const items = formatEntries(value, limit, options, seen, depth + 1);
      for (const key of options.showHidden ? Reflect.ownKeys(value) : Object.keys(value)) {
        if (typeof key === "string" && isArrayIndex(key) && Number(key) < value.length) continue;
        items.push(propertyLabel(value, key, options) + ": " + formatProperty(value, key, options, seen, depth + 1));
      }
      const list = formatContainer("[", items, "]", options, depth);
      return typedArray ? `${constructorName(value)}(${value.length}) ${list}` : list;
    }
    let mapSize;
    try { mapSize = mapSizeGetter.call(value); } catch {}
    if (mapSize !== undefined) {
      if (truncated) return "[Object]";
      const items = [...mapEntries.call(value)].map(
        ([k, v]) => `${formatValue(k, options, seen, depth + 1)} => ${formatValue(v, options, seen, depth + 1)}`,
      );
      const header = nullProto ? `[Map(${mapSize}): null prototype]` : `Map(${mapSize})`;
      return items.length === 0 ? `${header} {}` : `${header} { ${items.join(", ")} }`;
    }
    let setSize;
    try { setSize = setSizeGetter.call(value); } catch {}
    if (setSize !== undefined) {
      if (truncated) return "[Object]";
      const items = [...setValues.call(value)].map((v) => formatValue(v, options, seen, depth + 1));
      const header = nullProto ? `[Set(${setSize}): null prototype]` : `Set(${setSize})`;
      return items.length === 0 ? `${header} {}` : `${header} { ${items.join(", ")} }`;
    }
    if (__node.isArrayBuffer(value)) {
      if (truncated) return "[Object]";
      const byteLength = abByteLengthGetter.call(value);
      const detached = abDetachedGetter.call(value);
      const header = nullProto ? "[ArrayBuffer: null prototype]" : "ArrayBuffer";
      if (detached) return `${header} { (detached), [byteLength]: 0 }`;
      const bytes = new Uint8Array(value);
      const hex = [...bytes.subarray(0, 50)].map((b) => b.toString(16).padStart(2, "0")).join(" ");
      const contents = bytes.length > 0 ? `<${hex}${bytes.length > 50 ? " ..." : ""}>` : "<>";
      return `${header} { [Uint8Contents]: ${contents}, byteLength: ${byteLength} }`;
    }
    let keys = options.showHidden ? Reflect.ownKeys(value) : Object.keys(value);
    const symbols = options.showHidden ? [] : Object.getOwnPropertySymbols(value);
    if (symbols.length > 0) {
      keys = keys.concat(symbols.filter((key) => Object.prototype.propertyIsEnumerable.call(value, key)));
    }
    if (boxed !== undefined) {
      const primitive = boxedValue(value);
      // The characters of a String object are already in its label.
      if (typeof primitive === "string") {
        keys = keys.filter((key) => !(typeof key === "string" && isArrayIndex(key) && Number(key) < primitive.length));
      }
      if (keys.length === 0) return boxed;
      if (truncated) return nullProto ? `[${boxedType(primitive)}: null prototype]` : `[${constructorName(value) || "Object"}]`;
    }
    // Keep the null-prototype marker even when the recursion depth is exhausted. Empty
    // objects still print their braces; objects with visible properties print just the marker.
    const marker = "[Object: null prototype]";
    const ctor = nullProto ? undefined : constructorName(value);
    const prefix = boxed !== undefined ? boxed + " " : nullProto ? marker + " " : ctor && ctor !== "Object" ? `${ctor} ` : "";
    if (keys.length === 0) return prefix + "{}";
    if (truncated) return marker;
    const items = keys.map((k) => {
      const label = propertyLabel(value, k, options);
      return `${label}: ${formatProperty(value, k, options, seen, depth + 1)}`;
    });
    return formatContainer(prefix + "{", items, "}", options, depth);
  } finally {
    seen.delete(value);
  }
}

// ---- format -----------------------------------------------------------------------------------

const formatRegExp = /%[sdifjoOc%]/g;

const searchParamsPrototype = globalThis.URLSearchParams?.prototype;
const urlPrototype = globalThis.URL.prototype;
const urlHrefGetter = Object.getOwnPropertyDescriptor(urlPrototype, "href").get;

// Whether `%s` would only reach a built-in toString(), which says less than inspect() does.
function hasBuiltInToString(original) {
  const value = unwrapProxy(original);
  if (value === null) return true;
  const methods = ["toString", Symbol.toPrimitive].filter((key) => typeof value[key] === "function");
  if (methods.length === 0) return true;
  const hasOwnMethod = (owner) => methods.some((key) => Object.prototype.hasOwnProperty.call(owner, key));
  let owner = value;
  while (owner !== null && !hasOwnMethod(owner)) owner = Object.getPrototypeOf(owner);
  if (owner === value || owner === null) return false;
  // %s uses the query string, not the custom inspection of URLSearchParams.
  // Do not stringify through a proxy or read a replaced backing getter.
  if (owner === searchParamsPrototype)
    return original !== value || !Array.isArray(Object.getOwnPropertyDescriptor(value, "_list")?.value);
  if (owner === urlPrototype) {
    const c = Object.getOwnPropertyDescriptor(value, "_c")?.value;
    if (original !== value || !c || typeof Object.getOwnPropertyDescriptor(c, "href")?.value !== "string") return true;
    // URL.toString reads href. Only use it when that accessor is the built-in one.
    for (let proto = value; proto !== null; proto = Object.getPrototypeOf(proto)) {
      const descriptor = Object.getOwnPropertyDescriptor(proto, "href");
      if (descriptor) return descriptor.get !== urlHrefGetter;
    }
    return true;
  }
  const descriptor = Object.getOwnPropertyDescriptor(owner, "constructor");
  const constructor = descriptor && descriptor.value;
  return typeof constructor === "function" && globalThis[constructor.name] === constructor;
}

function formatWithOptions(inspectOptions, ...args) {
  const first = args[0];
  const numericSeparator = inspectOptions?.numericSeparator;
  let str = "";
  let a = 0;
  if (typeof first === "string") {
    if (args.length === 1) return first;
    a = 1;
    str = first.replace(formatRegExp, (match) => {
      if (match === "%%") return "%";
      if (a >= args.length) return match;
      const arg = args[a++];
      switch (match) {
        case "%s":
          if (typeof arg === "number" || typeof arg === "bigint") return formatNumeric(arg, numericSeparator);
          return typeof arg === "object" && arg !== null && hasBuiltInToString(arg)
            ? inspect(arg, { ...inspectOptions, depth: 0 }) : String(arg);
        case "%d":
          return typeof arg === "symbol" ? "NaN" : formatNumeric(typeof arg === "bigint" ? arg : Number(arg), numericSeparator);
        case "%i":
          return typeof arg === "symbol" ? "NaN" : formatNumeric(typeof arg === "bigint" ? arg : parseInt(arg, 10), numericSeparator);
        case "%f":
          return typeof arg === "symbol" ? "NaN" : formatNumeric(parseFloat(arg), numericSeparator);
        case "%j":
          try { return JSON.stringify(arg); } catch { return "[Circular]"; }
        case "%o":
        case "%O":
          return inspect(arg, { ...inspectOptions, showHidden: match === "%o" });
        case "%c":
          return ""; // CSS directive — ignored outside a browser
        default:
          return match;
      }
    });
  }
  for (; a < args.length; a++) {
    const arg = args[a];
    str += (a > 0 ? " " : "") + (typeof arg === "string" ? arg : inspect(arg, inspectOptions));
  }
  return str;
}

function format(...args) {
  return formatWithOptions({}, ...args);
}

// ---- deprecate / promisify / callbackify ------------------------------------------------------

function deprecate(fn, msg, code) {
  let warned = false;
  function deprecated(...args) {
    if (!warned) {
      warned = true;
      if (typeof console !== "undefined" && console.error) {
        console.error(`DeprecationWarning:${code ? ` [${code}]` : ""} ${msg}`);
      }
    }
    return Reflect.apply(fn, this, args);
  }
  return deprecated;
}

const kCustomPromisify = Symbol.for("nodejs.util.promisify.custom");

function markPromisified(fn) {
  // A second promisify() must return this promise implementation, not wait for another callback.
  return Object.defineProperty(fn, kCustomPromisify, {
    value: fn, enumerable: false, writable: false, configurable: true,
  });
}

function promisify(original) {
  if (typeof original !== "function") throw codedError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "original" argument must be of type function');
  const custom = original[kCustomPromisify];
  if (custom) {
    if (typeof custom !== "function")
      throw codedError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "util.promisify.custom" property must be of type function');
    return markPromisified(custom);
  }
  function fn(...args) {
    return new Promise((resolve, reject) => {
      original.call(this, ...args, (err, ...values) => {
        if (err) return reject(err);
        resolve(values.length > 1 ? values[0] : values[0]);
      });
    });
  }
  Object.setPrototypeOf(fn, Object.getPrototypeOf(original));
  return markPromisified(fn);
}
promisify.custom = kCustomPromisify;

function callbackify(original) {
  if (typeof original !== "function") throw codedError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "original" argument must be of type function');
  return function (...args) {
    const cb = args.pop();
    if (typeof cb !== "function")
      throw codedError(TypeError, "ERR_INVALID_ARG_TYPE", "The last argument must be of type function");
    original.apply(this, args).then(
      (value) => queueMicrotask(() => cb(null, value)),
      (err) => queueMicrotask(() => cb(err || new Error("Promise was rejected with a falsy value"))),
    );
  };
}

// ---- util/types -------------------------------------------------------------------------------
// The engine gives every builtin an accurate `Object.prototype.toString` tag (Map, Promise,
// GeneratorFunction, Map Iterator, boxed Number/String/…, ArrayBuffer vs SharedArrayBuffer, …),
// so most of these predicates are exact. The few the engine cannot observe are noted inline and
// return false honestly rather than guessing.

const objToString = Object.prototype.toString;
const tagOf = (v) => {
  const s = objToString.call(v);
  return s.slice(8, s.length - 1); // "[object X]" -> "X"
};
const isObjectValue = (v) => v !== null && typeof v === "object";
const BOXED_TAGS = new Set(["Number", "String", "Boolean", "Symbol", "BigInt"]);

const types = {
  // C++ external pointers have no JS representation in lumen, so nothing is ever an External.
  isExternal: () => false,
  isProxy: (v) => __node.isProxy(v),
  // crypto loads after util, so resolve the constructor lazily when the predicate is called.
  isKeyObject: (v) => {
    const crypto = __builtins.get("crypto");
    return !!crypto && typeof crypto.KeyObject === "function" && v instanceof crypto.KeyObject;
  },

  isDate: (v) => tagOf(v) === "Date",
  isRegExp: (v) => tagOf(v) === "RegExp",
  isArgumentsObject: (v) => tagOf(v) === "Arguments",
  isNativeError: (v) => v instanceof Error,
  isMap: (v) => tagOf(v) === "Map",
  isSet: (v) => tagOf(v) === "Set",
  isMapIterator: (v) => tagOf(v) === "Map Iterator",
  isSetIterator: (v) => tagOf(v) === "Set Iterator",
  isWeakMap: (v) => tagOf(v) === "WeakMap",
  isWeakSet: (v) => tagOf(v) === "WeakSet",
  isPromise: (v) => tagOf(v) === "Promise",
  isGeneratorFunction: (v) => tagOf(v) === "GeneratorFunction",
  isAsyncFunction: (v) => tagOf(v) === "AsyncFunction",
  isGeneratorObject: (v) => tagOf(v) === "Generator",
  isModuleNamespaceObject: (v) => tagOf(v) === "Module",

  isNumberObject: (v) => isObjectValue(v) && tagOf(v) === "Number",
  isStringObject: (v) => isObjectValue(v) && tagOf(v) === "String",
  isBooleanObject: (v) => isObjectValue(v) && tagOf(v) === "Boolean",
  isSymbolObject: (v) => isObjectValue(v) && tagOf(v) === "Symbol",
  isBigIntObject: (v) => isObjectValue(v) && tagOf(v) === "BigInt",
  isBoxedPrimitive: (v) => isObjectValue(v) && BOXED_TAGS.has(tagOf(v)),

  isArrayBuffer: (v) => tagOf(v) === "ArrayBuffer",
  isSharedArrayBuffer: (v) => tagOf(v) === "SharedArrayBuffer",
  isAnyArrayBuffer: (v) => {
    const t = tagOf(v);
    return t === "ArrayBuffer" || t === "SharedArrayBuffer";
  },
  isDataView: (v) => tagOf(v) === "DataView",
  isArrayBufferView: (v) => ArrayBuffer.isView(v),
  isTypedArray: (v) => ArrayBuffer.isView(v) && tagOf(v) !== "DataView",

  isUint8Array: (v) => v instanceof Uint8Array,
  isUint8ClampedArray: (v) => v instanceof Uint8ClampedArray,
  isUint16Array: (v) => v instanceof Uint16Array,
  isUint32Array: (v) => v instanceof Uint32Array,
  isInt8Array: (v) => v instanceof Int8Array,
  isInt16Array: (v) => v instanceof Int16Array,
  isInt32Array: (v) => v instanceof Int32Array,
  isFloat16Array: (v) => typeof Float16Array !== "undefined" && v instanceof Float16Array,
  isFloat32Array: (v) => v instanceof Float32Array,
  isFloat64Array: (v) => v instanceof Float64Array,
  isBigInt64Array: (v) => v instanceof BigInt64Array,
  isBigUint64Array: (v) => v instanceof BigUint64Array,

  // CryptoKey is a WebCrypto global in lumen, so this one is observable.
  isCryptoKey: (v) => typeof CryptoKey !== "undefined" && v instanceof CryptoKey,
};

__builtins.set("util/types", types);

// ---- coded errors -----------------------------------------------------------------------------
// Node attaches a stable `.code` to these errors; downstream code (and our own tests) branch on it.

function codedError(Ctor, code, message) {
  const err = new Ctor(message);
  err.code = code;
  return err;
}

// ---- system error names -----------------------------------------------------------------------
// libuv's errors in its own order. It negates the host's errno, and uses the number here for
// an error that the host does not have. Windows has no errno of its own, so it uses them all.
const SYS_ERRORS = [
  ["E2BIG", -4093, "argument list too long"],
  ["EACCES", -4092, "permission denied"],
  ["EADDRINUSE", -4091, "address already in use"],
  ["EADDRNOTAVAIL", -4090, "address not available"],
  ["EAFNOSUPPORT", -4089, "address family not supported"],
  ["EAGAIN", -4088, "resource temporarily unavailable"],
  ["EAI_ADDRFAMILY", -3000, "address family not supported"],
  ["EAI_AGAIN", -3001, "temporary failure"],
  ["EAI_BADFLAGS", -3002, "bad ai_flags value"],
  ["EAI_BADHINTS", -3013, "invalid value for hints"],
  ["EAI_CANCELED", -3003, "request canceled"],
  ["EAI_FAIL", -3004, "permanent failure"],
  ["EAI_FAMILY", -3005, "ai_family not supported"],
  ["EAI_MEMORY", -3006, "out of memory"],
  ["EAI_NODATA", -3007, "no address"],
  ["EAI_NONAME", -3008, "unknown node or service"],
  ["EAI_OVERFLOW", -3009, "argument buffer overflow"],
  ["EAI_PROTOCOL", -3014, "resolved protocol is unknown"],
  ["EAI_SERVICE", -3010, "service not available for socket type"],
  ["EAI_SOCKTYPE", -3011, "socket type not supported"],
  ["EALREADY", -4084, "connection already in progress"],
  ["EBADF", -4083, "bad file descriptor"],
  ["EBUSY", -4082, "resource busy or locked"],
  ["ECANCELED", -4081, "operation canceled"],
  ["ECHARSET", -4080, "invalid Unicode character"],
  ["ECONNABORTED", -4079, "software caused connection abort"],
  ["ECONNREFUSED", -4078, "connection refused"],
  ["ECONNRESET", -4077, "connection reset by peer"],
  ["EDESTADDRREQ", -4076, "destination address required"],
  ["EEXIST", -4075, "file already exists"],
  ["EFAULT", -4074, "bad address in system call argument"],
  ["EFBIG", -4036, "file too large"],
  ["EHOSTUNREACH", -4073, "host is unreachable"],
  ["EINTR", -4072, "interrupted system call"],
  ["EINVAL", -4071, "invalid argument"],
  ["EIO", -4070, "i/o error"],
  ["EISCONN", -4069, "socket is already connected"],
  ["EISDIR", -4068, "illegal operation on a directory"],
  ["ELOOP", -4067, "too many symbolic links encountered"],
  ["EMFILE", -4066, "too many open files"],
  ["EMSGSIZE", -4065, "message too long"],
  ["ENAMETOOLONG", -4064, "name too long"],
  ["ENETDOWN", -4063, "network is down"],
  ["ENETUNREACH", -4062, "network is unreachable"],
  ["ENFILE", -4061, "file table overflow"],
  ["ENOBUFS", -4060, "no buffer space available"],
  ["ENODEV", -4059, "no such device"],
  ["ENOENT", -4058, "no such file or directory"],
  ["ENOMEM", -4057, "not enough memory"],
  ["ENONET", -4056, "machine is not on the network"],
  ["ENOPROTOOPT", -4035, "protocol not available"],
  ["ENOSPC", -4055, "no space left on device"],
  ["ENOSYS", -4054, "function not implemented"],
  ["ENOTCONN", -4053, "socket is not connected"],
  ["ENOTDIR", -4052, "not a directory"],
  ["ENOTEMPTY", -4051, "directory not empty"],
  ["ENOTSOCK", -4050, "socket operation on non-socket"],
  ["ENOTSUP", -4049, "operation not supported on socket"],
  ["EOVERFLOW", -4026, "value too large for defined data type"],
  ["EPERM", -4048, "operation not permitted"],
  ["EPIPE", -4047, "broken pipe"],
  ["EPROTO", -4046, "protocol error"],
  ["EPROTONOSUPPORT", -4045, "protocol not supported"],
  ["EPROTOTYPE", -4044, "protocol wrong type for socket"],
  ["ERANGE", -4034, "result too large"],
  ["EROFS", -4043, "read-only file system"],
  ["ESHUTDOWN", -4042, "cannot send after transport endpoint shutdown"],
  ["ESPIPE", -4041, "invalid seek"],
  ["ESRCH", -4040, "no such process"],
  ["ETIMEDOUT", -4039, "connection timed out"],
  ["ETXTBSY", -4038, "text file is busy"],
  ["EXDEV", -4037, "cross-device link not permitted"],
  ["UNKNOWN", -4094, "unknown error"],
  ["EOF", -4095, "end of file"],
  ["ENXIO", -4033, "no such device or address"],
  ["EMLINK", -4032, "too many links"],
  ["EHOSTDOWN", -4031, "host is down"],
  ["EREMOTEIO", -4030, "remote I/O error"],
  ["ENOTTY", -4029, "inappropriate ioctl for device"],
  ["EFTYPE", -4028, "inappropriate file type or format"],
  ["EILSEQ", -4027, "illegal byte sequence"],
  ["ESOCKTNOSUPPORT", -4025, "socket type not supported"],
  ["ENODATA", -4024, "no data available"],
  ["EUNATCH", -4023, "protocol driver not attached"],
  ["ENOEXEC", -4022, "exec format error"],
];
// Unix numbers that node:os does not list.
const UNLISTED_ERRNO = {
  linux: {
    EHOSTDOWN: 112, ENONET: 64, EREMOTEIO: 121, ESHUTDOWN: 108, ESOCKTNOSUPPORT: 94, EUNATCH: 49,
  },
  darwin: { EFTYPE: 79, EHOSTDOWN: 64, ESHUTDOWN: 58, ESOCKTNOSUPPORT: 44 },
};

const { platform } = __osInfo;
const hostErrno = platform === "win32" ? {} : { ...os.constants.errno, ...UNLISTED_ERRNO[platform] };
const sysErrorMap = new Map();
for (const [name, number, message] of SYS_ERRORS) {
  sysErrorMap.set(name in hostErrno ? -hostErrno[name] : number, [name, message]);
}

function validateErrno(err) {
  if (typeof err !== "number") throw new TypeError('The "err" argument must be of type number.');
  if (err >= 0 || !Number.isInteger(err)) {
    throw new RangeError(`The value of "err" is out of range. It must be a negative integer. Received ${err}`);
  }
}
function getSystemErrorName(err) {
  validateErrno(err);
  const entry = sysErrorMap.get(err);
  return entry ? entry[0] : `Unknown system error ${err}`;
}
function getSystemErrorMessage(err) {
  validateErrno(err);
  const entry = sysErrorMap.get(err);
  return entry ? entry[1] : `Unknown system error ${err}`;
}
function getSystemErrorMap() {
  return new Map(sysErrorMap);
}

function _errnoException(err, syscall, original) {
  const name = getSystemErrorName(err);
  let message = `${syscall} ${name}`;
  if (original) message += ` ${original}`;
  const e = new Error(message);
  e.errno = err;
  e.code = name;
  e.syscall = syscall;
  return e;
}
function _exceptionWithHostPort(err, syscall, address, port, additional) {
  const name = getSystemErrorName(err);
  let details = "";
  if (port && port > 0) details = ` ${address}:${port}`;
  else if (address) details = ` ${address}`;
  if (additional) details += ` - Local (${additional})`;
  const e = new Error(`${syscall} ${name}${details}`);
  e.errno = err;
  e.code = name;
  e.syscall = syscall;
  if (address) e.address = address;
  if (port) e.port = port;
  return e;
}

// ---- log / debuglog ---------------------------------------------------------------------------

const LOG_MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const pad2 = (n) => String(n).padStart(2, "0");
function log(...args) {
  const d = new Date();
  const stamp = `${pad2(d.getDate())} ${LOG_MONTHS[d.getMonth()]} ${pad2(d.getHours())}:${pad2(d.getMinutes())}:${pad2(d.getSeconds())}`;
  if (typeof console !== "undefined" && console.log) console.log("%s - %s", stamp, format(...args));
}

function debuglog(section, cb) {
  section = String(section).toUpperCase();
  let enabledState = null;
  const isEnabled = () => {
    if (enabledState === null) {
      const env = (typeof process !== "undefined" && process.env && process.env.NODE_DEBUG) || "";
      enabledState = env
        .split(/[\s,]+/)
        .filter(Boolean)
        .some((token) => new RegExp(`^${token.toUpperCase().replace(/[*]/g, ".*")}$`).test(section));
    }
    return enabledState;
  };
  let notified = false;
  const logger = function (...args) {
    if (!isEnabled()) return;
    if (!notified && typeof cb === "function") {
      notified = true;
      cb(logger);
    }
    const pid = (typeof process !== "undefined" && process.pid) || 0;
    if (typeof console !== "undefined" && console.error) {
      console.error("%s %d: %s", section, pid, formatWithOptions({}, ...args));
    }
  };
  Object.defineProperty(logger, "enabled", { get: isEnabled, enumerable: true, configurable: true });
  return logger;
}

// ---- ANSI text helpers ------------------------------------------------------------------------

const ANSI_CODES = {
  reset: [0, 0], bold: [1, 22], dim: [2, 22], italic: [3, 23], underline: [4, 24],
  blink: [5, 25], inverse: [7, 27], hidden: [8, 28], strikethrough: [9, 29],
  doubleunderline: [21, 24], black: [30, 39], red: [31, 39], green: [32, 39],
  yellow: [33, 39], blue: [34, 39], magenta: [35, 39], cyan: [36, 39], white: [37, 39],
  bgBlack: [40, 49], bgRed: [41, 49], bgGreen: [42, 49], bgYellow: [43, 49], bgBlue: [44, 49],
  bgMagenta: [45, 49], bgCyan: [46, 49], bgWhite: [47, 49], framed: [51, 54], overlined: [53, 55],
  gray: [90, 39], redBright: [91, 39], greenBright: [92, 39], yellowBright: [93, 39],
  blueBright: [94, 39], magentaBright: [95, 39], cyanBright: [96, 39], whiteBright: [97, 39],
  bgGray: [100, 49], bgRedBright: [101, 49], bgGreenBright: [102, 49], bgYellowBright: [103, 49],
  bgBlueBright: [104, 49], bgMagentaBright: [105, 49], bgCyanBright: [106, 49], bgWhiteBright: [107, 49],
};

inspect.colors = ANSI_CODES;

// Matches ANSI/VT escape sequences (CSI colour/style codes and OSC strings).
const ANSI_PATTERN = /[][[\]()#;?]*(?:(?:(?:\d{1,4}(?:;\d{0,4})*)?[0-9A-ORZcf-nqry=><~])|(?:[a-zA-Z\d]+(?:;[-a-zA-Z\d/#&.:=?%@~_]*)*)?)/g;

function stripVTControlCharacters(str) {
  if (typeof str !== "string") throw new TypeError('The "str" argument must be of type string.');
  return str.replace(ANSI_PATTERN, "");
}

function isStyleTextStream(stream) {
  return stream._readableState || stream._writableState ||
    ((typeof stream.write === "function" || typeof stream.pipe === "function") && typeof stream.on === "function") ||
    (typeof stream.pipeThrough === "function" && typeof stream.getReader === "function" && typeof stream.cancel === "function") ||
    (typeof stream.getWriter === "function" && typeof stream.abort === "function");
}

function shouldColorize(stream) {
  if (!isStyleTextStream(stream)) {
    throw codedError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "stream" argument must be an instance of ReadableStream, WritableStream, or Stream.');
  }
  const { FORCE_COLOR, NO_COLOR, NODE_DISABLE_COLORS, TERM } = process.env;
  if (FORCE_COLOR !== undefined) {
    return ["", "true", "1", "2", "3"].includes(FORCE_COLOR);
  }
  if (!stream?.isTTY) return false;
  if (typeof stream.getColorDepth === "function") return stream.getColorDepth() > 2;
  // Lumen's standard streams may lack the TTY color-depth method.
  if (stream === process.stdout || stream === process.stderr) {
    return !NO_COLOR && !NODE_DISABLE_COLORS && TERM !== "dumb";
  }
  return true;
}

function styleText(fmt, text, options) {
  if (typeof text !== "string") throw new TypeError('The "text" argument must be of type string.');
  const opts = options || {};
  if (opts.validateStream !== undefined && typeof opts.validateStream !== "boolean") {
    throw codedError(TypeError, "ERR_INVALID_ARG_TYPE", "options.validateStream must be a boolean");
  }
  const colorize = opts.validateStream === false || shouldColorize(opts.stream ?? process.stdout);
  const formats = Array.isArray(fmt) ? fmt : [fmt];
  let open = "";
  let close = "";
  const restore = new Map();
  for (const name of formats) {
    const code = Object.hasOwn(inspect.colors, name) ? inspect.colors[name] : undefined;
    if (code === undefined) {
      throw codedError(TypeError, "ERR_INVALID_ARG_VALUE", `The argument 'format' must be a valid color/style. Received ${JSON.stringify(name)}`);
    }
    if (!colorize) continue;
    const start = "\x1b[" + code[0] + "m";
    const end = "\x1b[" + code[1] + "m";
    open += start;
    close = end + close;
    // Colors share a reset code. The last selected color is the active one.
    restore.set(end, start);
  }
  if (!colorize) return text;
  if (text.includes("\x1b[")) {
    text = text.replace(/\x1b\[\d+m/g, sequence => {
      if (sequence === "\x1b[0m") return sequence + open;
      return sequence + (restore.get(sequence) || "");
    });
  }
  return `${open}${text}${close}`;
}

// ---- toUSVString ------------------------------------------------------------------------------
// Replace lone/unpaired surrogate code units with U+FFFD, yielding a well-formed USV string.

function toUSVString(str) {
  str = `${str}`;
  return str.replace(/[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/g, "�");
}

// ---- isDeepStrictEqual ------------------------------------------------------------------------

function ownEnumerableKeys(obj) {
  const keys = [];
  for (const key of Reflect.ownKeys(obj)) {
    const desc = Object.getOwnPropertyDescriptor(obj, key);
    if (desc && desc.enumerable) keys.push(key);
  }
  return keys;
}

function deepStrictEqual(a, b, seen, skipPrototype) {
  if (Object.is(a, b)) return true;
  if (typeof a !== "object" || typeof b !== "object" || a === null || b === null) return false;
  if (!skipPrototype && Object.getPrototypeOf(a) !== Object.getPrototypeOf(b)) return false;

  const tag = tagOf(a);
  if (tag !== tagOf(b)) return false;

  const prior = seen.get(a);
  if (prior !== undefined) return prior === b;
  seen.set(a, b);
  const equal = sameContents(a, b, tag, seen, skipPrototype);
  // Only cycles need the pair. An object shared within `a` may match separate copies in `b`.
  seen.delete(a);
  return equal;
}

function sameContents(a, b, tag, seen, skipPrototype) {
  if (!sameURLValue(a, b)) return false;
  if (isNativeError(a) || isNativeError(b)) {
    if (!sameErrorFields(a, b, (x, y) => deepStrictEqual(x, y, seen, skipPrototype))) return false;
  }
  if (tag === "Date") {
    const ta = dateGetTime.call(a);
    const tb = dateGetTime.call(b);
    if (!Object.is(ta, tb)) return false;
  }
  if (tag === "RegExp") {
    if (a.source !== b.source || a.flags !== b.flags || a.lastIndex !== b.lastIndex) return false;
  }
  // An own Symbol.toStringTag can hide the boxed tag. Node compares only keys for the "Object" tag.
  if (tag !== "Object" && !Object.is(boxedValue(a), boxedValue(b))) return false;
  if (tag === "ArrayBuffer" || tag === "SharedArrayBuffer") {
    if (a.byteLength !== b.byteLength) return false;
    if (!bytesEqual(new Uint8Array(a), new Uint8Array(b))) return false;
  }
  const left = dataViewBytes(a), right = dataViewBytes(b);
  if (left || right) {
    if (!left || !right || a.byteLength !== b.byteLength || !bytesEqual(left, right)) return false;
  } else if (ArrayBuffer.isView(a)) {
    if (a.length !== b.length) return false;
    const x = typedArrayBits(a), y = typedArrayBits(b);
    for (let i = 0; i < x.length; i++) if (x[i] !== y[i]) return false;
  }
  if (tag === "Map") {
    if (a.size !== b.size) return false;
    const bRemaining = new Set(b.keys());
    for (const [k, v] of a) {
      if (b.has(k)) {
        if (!deepStrictEqual(v, b.get(k), seen, skipPrototype)) return false;
        bRemaining.delete(k);
      } else {
        // Object key: find a structurally-equal, not-yet-matched key in b.
        let matched = false;
        for (const bk of bRemaining) {
          if (deepStrictEqual(k, bk, seen, skipPrototype) && deepStrictEqual(v, b.get(bk), seen, skipPrototype)) {
            bRemaining.delete(bk);
            matched = true;
            break;
          }
        }
        if (!matched) return false;
      }
    }
  }
  if (tag === "Set") {
    if (a.size !== b.size) return false;
    const bRemaining = new Set(b);
    for (const v of a) {
      if (bRemaining.has(v)) {
        bRemaining.delete(v);
      } else {
        let matched = false;
        for (const bv of bRemaining) {
          if (deepStrictEqual(v, bv, seen, skipPrototype)) {
            bRemaining.delete(bv);
            matched = true;
            break;
          }
        }
        if (!matched) return false;
      }
    }
  }

  const keysA = ownEnumerableKeys(a);
  const keysB = ownEnumerableKeys(b);
  if (keysA.length !== keysB.length) return false;
  for (const key of keysA) {
    if (!Object.prototype.propertyIsEnumerable.call(b, key)) return false;
    if (!deepStrictEqual(a[key], b[key], seen, skipPrototype)) return false;
  }
  return true;
}

function isDeepStrictEqual(a, b, skipPrototype = false) {
  if (typeof skipPrototype !== "boolean") {
    throw codedError(TypeError, "ERR_INVALID_ARG_TYPE", "skipPrototype must be a boolean");
  }
  return deepStrictEqual(a, b, new Map(), skipPrototype);
}

// ---- AbortSignal helpers ----------------------------------------------------------------------

function aborted(signal, resource) {
  if (signal == null || typeof signal.addEventListener !== "function") {
    throw new TypeError('The "signal" argument must be an instance of AbortSignal.');
  }
  if (signal.aborted) return Promise.resolve();
  return new Promise((resolve) => {
    signal.addEventListener("abort", () => resolve(), { once: true });
  });
}

// lumen has no MessagePort transfer, so the "transferable" marker is a no-op; these return real,
// fully-functional controllers/signals so the common non-transfer usage works.
function transferableAbortController() {
  return new AbortController();
}
function transferableAbortSignal(signal) {
  return signal;
}

// ---- getCallSites -----------------------------------------------------------------------------
function getCallSites(count = 10, options = {}) {
  if (count !== null && typeof count === "object") {
    options = count;
    count = 10;
  }
  if (typeof count !== "number") throw codedError(TypeError, "ERR_INVALID_ARG_TYPE", "frameCount must be a number");
  if (!Number.isInteger(count) || count < 1 || count > 200) {
    throw codedError(RangeError, "ERR_OUT_OF_RANGE", "frameCount must be an integer between 1 and 200");
  }
  if (!options || typeof options !== "object" || Array.isArray(options)) {
    throw codedError(TypeError, "ERR_INVALID_ARG_TYPE", "options must be an object");
  }
  const sourceMap = options.sourceMap;
  if (sourceMap !== undefined && typeof sourceMap !== "boolean") {
    throw codedError(TypeError, "ERR_INVALID_ARG_TYPE", "options.sourceMap must be a boolean");
  }
  // Keep capture independent of Error.prepareStackTrace and Error.stackTraceLimit.
  // Reflection exposes function names but no source offsets or script IDs.
  const names = __node.stackFrameNames(getCallSites, count);
  // A top-level eval or module has no enclosing function activation.
  if (!names.length) names.push(null);
  return names.map(name => {
    const site = makeCallSite(name);
    return Object.assign(Object.create(null), {
      functionName: name ?? "",
      scriptId: "0",
      scriptName: site.getFileName(),
      lineNumber: site.getLineNumber(),
      columnNumber: site.getColumnNumber(),
      column: site.getColumnNumber(),
    });
  });
}
const getCallSite = getCallSites;

// ---- parseEnv ---------------------------------------------------------------------------------

function parseEnv(content) {
  content = `${content}`;
  const result = Object.create(null);
  const n = content.length;
  let i = 0;
  const isSpace = (c) => c === " " || c === "\t" || c === "\r" || c === "\n";
  while (i < n) {
    while (i < n && isSpace(content[i])) i++;
    if (i >= n) break;
    if (content[i] === "#") {
      while (i < n && content[i] !== "\n") i++;
      continue;
    }
    if (content.startsWith("export", i) && isSpace(content[i + 6] || " ")) {
      i += 6;
      while (i < n && (content[i] === " " || content[i] === "\t")) i++;
    }
    let key = "";
    while (i < n && content[i] !== "=" && content[i] !== "\n") key += content[i++];
    key = key.trim();
    if (content[i] !== "=") {
      while (i < n && content[i] !== "\n") i++;
      continue;
    }
    i++; // skip '='
    while (i < n && (content[i] === " " || content[i] === "\t")) i++;
    let value = "";
    const quote = content[i];
    if (quote === '"' || quote === "'" || quote === "`") {
      i++;
      while (i < n) {
        if (content[i] === quote) {
          // An inner quote is part of the value unless it ends the assignment.
          let end = i + 1;
          while (content[end] === " " || content[end] === "\t") end++;
          if (end === n || content[end] === "\r" || content[end] === "\n" || content[end] === "#") break;
        }
        if (quote === '"' && content[i] === "\\" && i + 1 < n) {
          const next = content[i + 1];
          value += next === "n" ? "\n" : next === "t" ? "\t" : next === "r" ? "\r" : next;
          i += 2;
          continue;
        }
        value += content[i++];
      }
      if (i === n) throw new SyntaxError("Unterminated quoted value for " + key);
      i++; // closing quote
    } else {
      while (i < n && content[i] !== "\n") value += content[i++];
      const comment = value.indexOf(" #");
      if (comment !== -1) value = value.slice(0, comment);
      value = value.trim();
    }
    if (key && key !== "__proto__") result[key] = value;
  }
  return result;
}

// ---- parseArgs --------------------------------------------------------------------------------
// Faithful port of Node's tokenizer + option store, covering strict/non-strict, short groups,
// inline values, `multiple`, defaults, positionals, the `--` terminator, and `tokens`.

function findLongFromShort(short, options) {
  for (const name of Object.keys(options)) {
    if (options[name] && options[name].short === short) return name;
  }
  return undefined;
}
function optionType(long, options) {
  return options[long] ? options[long].type : undefined;
}
function isOptionLikeValue(value) {
  return value != null && value.length > 1 && value[0] === "-";
}

function tokenizeArgs(args, options) {
  const tokens = [];
  const remaining = args.slice();
  while (remaining.length > 0) {
    const arg = remaining.shift();
    const nextArg = remaining[0];
    let index = args.length - remaining.length - 1;

    if (arg === "--") {
      tokens.push({ kind: "option-terminator", index });
      for (const rest of remaining) tokens.push({ kind: "positional", index: ++index, value: rest });
      break;
    }

    const isShort = arg.length >= 2 && arg[0] === "-" && arg[1] !== "-";
    const isLong = arg.length > 2 && arg[0] === "-" && arg[1] === "-";

    if (isShort) {
      // Emit every option from this argv entry at its original index.
      // Only a string option can consume the remainder or the next argument.
      for (let c = 1; c < arg.length; c++) {
        const short = arg[c];
        const long = findLongFromShort(short, options) ?? short;
        const takesValue = optionType(long, options) === "string";
        let value, inlineValue;
        if (takesValue) {
          if (c + 1 < arg.length) {
            value = arg.slice(c + 1);
            inlineValue = true;
          } else if (nextArg !== undefined) {
            value = remaining.shift();
            inlineValue = false;
          }
        }
        tokens.push({ kind: "option", name: long, rawName: "-" + short, index, value, inlineValue });
        if (takesValue) break;
      }
      continue;
    }

    if (isLong) {
      const eq = arg.indexOf("=");
      if (eq === -1) {
        const long = arg.slice(2);
        let value;
        let inlineValue;
        if (optionType(long, options) === "string" && nextArg !== undefined) {
          value = remaining.shift();
          inlineValue = false;
        }
        tokens.push({ kind: "option", name: long, rawName: arg, index, value, inlineValue });
      } else {
        const long = arg.slice(2, eq);
        tokens.push({ kind: "option", name: long, rawName: `--${long}`, index, value: arg.slice(eq + 1), inlineValue: true });
      }
      continue;
    }

    tokens.push({ kind: "positional", index, value: arg });
  }
  return tokens;
}

function storeOption(long, value, options, values) {
  if (long === "__proto__") return;
  const newValue = value === undefined ? true : value;
  if (options[long] && options[long].multiple) {
    if (Object.prototype.hasOwnProperty.call(values, long)) values[long].push(newValue);
    else values[long] = [newValue];
  } else {
    values[long] = newValue;
  }
}

// Checks one field of the parseArgs config. Nested fields are properties, the top level are arguments.
function checkConfigField(value, name, type) {
  const valid = type === "object" ? value !== null && typeof value === "object" && !Array.isArray(value)
    : type === "Array" ? Array.isArray(value)
    : typeof value === type;
  if (valid) return;
  const kind = name.includes(".") ? "property" : "argument";
  const expected = type === "Array" ? "an instance of Array" : `of type ${type}`;
  throw codedError(TypeError, "ERR_INVALID_ARG_TYPE", `The "${name}" ${kind} must be ${expected}. Received ${describeReceived(value)}`);
}

function checkOptionConfig(option, name) {
  checkConfigField(option, name, "object");
  const type = Object.hasOwn(option, "type") ? option.type : undefined;
  if (type !== "string" && type !== "boolean") {
    throw codedError(TypeError, "ERR_INVALID_ARG_TYPE", `The "${name}.type" property must be ('string|boolean'). Received ${describeReceived(type)}`);
  }
  if (Object.hasOwn(option, "short")) {
    checkConfigField(option.short, `${name}.short`, "string");
    if (option.short.length !== 1) {
      throw codedError(TypeError, "ERR_INVALID_ARG_VALUE", `The property '${name}.short' must be a single character. Received ${inspect(option.short)}`);
    }
  }
  const multiple = Object.hasOwn(option, "multiple") ? option.multiple : false;
  checkConfigField(multiple, `${name}.multiple`, "boolean");
  const value = Object.hasOwn(option, "default") ? option.default : undefined;
  if (value === undefined) return;
  if (!multiple) return checkConfigField(value, `${name}.default`, type);
  checkConfigField(value, `${name}.default`, "Array");
  for (let i = 0; i < value.length; i++) checkConfigField(value[i], `${name}.default[${i}]`, type);
}

function parseArgs(config) {
  config = config || {};
  const args = config.args ?? (typeof process !== "undefined" && process.argv ? process.argv.slice(2) : []);
  const strict = config.strict ?? true;
  const allowPositionals = config.allowPositionals ?? !strict;
  const returnTokens = config.tokens ?? false;
  const allowNegative = Object.prototype.hasOwnProperty.call(config, "allowNegative")
    ? config.allowNegative ?? false
    : false;
  const options = config.options ?? {};

  checkConfigField(args, "args", "Array");
  checkConfigField(strict, "strict", "boolean");
  checkConfigField(allowPositionals, "allowPositionals", "boolean");
  checkConfigField(returnTokens, "tokens", "boolean");
  checkConfigField(allowNegative, "allowNegative", "boolean");
  checkConfigField(options, "options", "object");
  for (const name of Object.keys(options)) checkOptionConfig(options[name], `options.${name}`);

  const tokens = tokenizeArgs(args, options);
  const result = { values: Object.create(null), positionals: [] };
  if (returnTokens) result.tokens = tokens;

  for (const token of tokens) {
    if (token.kind === "option") {
      const negatedName = allowNegative && token.name.startsWith("no-")
        ? token.name.slice(3)
        : undefined;
      if (strict) {
        let optionName = token.name;
        if (!Object.prototype.hasOwnProperty.call(options, optionName)) {
          if (negatedName === undefined ||
              !Object.prototype.hasOwnProperty.call(options, negatedName) ||
              optionType(negatedName, options) !== "boolean") {
            throw codedError(TypeError, "ERR_PARSE_ARGS_UNKNOWN_OPTION", `Unknown option '${token.rawName}'`);
          }
          optionName = negatedName;
        }
        if (!token.inlineValue && isOptionLikeValue(token.value)) {
          throw codedError(TypeError, "ERR_PARSE_ARGS_INVALID_OPTION_VALUE", `Option '${token.rawName}' argument is ambiguous. Received '${token.value}'`);
        }
        const type = optionType(optionName, options);
        if (type === "string" && typeof token.value !== "string") {
          throw codedError(TypeError, "ERR_PARSE_ARGS_INVALID_OPTION_VALUE", `Option '${token.rawName} <value>' argument missing`);
        }
        if (type === "boolean" && token.value != null) {
          throw codedError(TypeError, "ERR_PARSE_ARGS_INVALID_OPTION_VALUE", `Option '${token.rawName}' does not take an argument`);
        }
      }
      let value = token.value;
      if (negatedName !== undefined && value === undefined) {
        // An explicit no-* boolean can pass validation under its own name
        // while the destination it would overwrite is a string option.
        if (strict && Object.hasOwn(options, negatedName) && optionType(negatedName, options) !== "boolean") {
          throw codedError(TypeError, "ERR_PARSE_ARGS_INVALID_OPTION_VALUE",
            "Cannot negate non-boolean option '--" + negatedName + "'");
        }
        token.name = negatedName;
        value = false;
      }
      storeOption(token.name, value, options, result.values);
    } else if (token.kind === "positional") {
      if (!allowPositionals) {
        throw codedError(TypeError, "ERR_PARSE_ARGS_UNEXPECTED_POSITIONAL", `Unexpected argument '${token.value}'. This command does not take positional arguments`);
      }
      result.positionals.push(token.value);
    }
  }

  for (const name of Object.keys(options)) {
    if (options[name].default !== undefined && !Object.prototype.hasOwnProperty.call(result.values, name)) {
      result.values[name] = options[name].default;
    }
  }
  return result;
}

// ---- diff (LCS) -------------------------------------------------------------------------------
// Returns an array of [operation, value] triples: 0 = unchanged, 1 = only in `actual`,
// -1 = only in `expected`. Strings are compared code point by code point.

function diff(actual, expected) {
  const isStr = typeof actual === "string";
  if (isStr) {
    if (typeof expected !== "string") {
      throw codedError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "expected" argument must be of type string.');
    }
    if (actual === expected) return [];
  } else if (!Array.isArray(actual) || !Array.isArray(expected)) {
    throw codedError(TypeError, "ERR_INVALID_ARG_TYPE", 'The "actual" and "expected" arguments must both be strings or both be arrays.');
  }

  const a = isStr ? [...actual] : actual;
  const b = isStr ? [...expected] : expected;
  for (let i = 0; i < a.length; i++) {
    if (typeof a[i] !== "string") throw codedError(TypeError, "ERR_INVALID_ARG_TYPE", `The "actual[${i}]" argument must be of type string.`);
  }
  for (let i = 0; i < b.length; i++) {
    if (typeof b[i] !== "string") throw codedError(TypeError, "ERR_INVALID_ARG_TYPE", `The "expected[${i}]" argument must be of type string.`);
  }

  const m = a.length;
  const k = b.length;
  const lcs = Array.from({ length: m + 1 }, () => new Array(k + 1).fill(0));
  for (let i = 1; i <= m; i++) {
    for (let j = 1; j <= k; j++) {
      lcs[i][j] = a[i - 1] === b[j - 1] ? lcs[i - 1][j - 1] + 1 : Math.max(lcs[i - 1][j], lcs[i][j - 1]);
    }
  }
  const out = [];
  let i = m;
  let j = k;
  while (i > 0 || j > 0) {
    if (i > 0 && j > 0 && a[i - 1] === b[j - 1]) {
      out.push([0, a[i - 1]]);
      i--;
      j--;
    } else if (j > 0 && (i === 0 || lcs[i][j - 1] >= lcs[i - 1][j])) {
      out.push([-1, b[j - 1]]);
      j--;
    } else {
      out.push([1, a[i - 1]]);
      i--;
    }
  }
  out.reverse();
  return out;
}

// ---- MIMEType / MIMEParams --------------------------------------------------------------------

const HTTP_TOKEN = /^[!#$%&'*+\-.^_`|~A-Za-z0-9]+$/;
const NEEDS_QUOTE = /[^!#$%&'*+\-.^_`|~A-Za-z0-9]/;

function serializeParamValue(value) {
  if (value.length === 0 || NEEDS_QUOTE.test(value)) {
    return `"${value.replace(/["\\]/g, "\\$&")}"`;
  }
  return value;
}

class MIMEParams {
  #data = new Map();

  get(name) {
    name = `${name}`;
    return this.#data.has(name) ? this.#data.get(name) : null;
  }
  has(name) {
    return this.#data.has(`${name}`);
  }
  set(name, value) {
    name = `${name}`;
    value = `${value}`;
    if (!HTTP_TOKEN.test(name)) {
      throw codedError(TypeError, "ERR_INVALID_MIME_SYNTAX", `The MIME parameter name "${name}" is invalid`);
    }
    this.#data.set(name, value);
  }
  delete(name) {
    this.#data.delete(`${name}`);
  }
  entries() {
    return this.#data.entries();
  }
  keys() {
    return this.#data.keys();
  }
  values() {
    return this.#data.values();
  }
  [Symbol.iterator]() {
    return this.#data.entries();
  }
  // Internal helpers used by the parser/serializer.
  _setRaw(name, value) {
    this.#data.set(name, value);
  }
  _serialize() {
    let out = "";
    for (const [name, value] of this.#data) out += `;${name}=${serializeParamValue(value)}`;
    return out;
  }
}

class MIMEType {
  #type;
  #subtype;
  #params = new MIMEParams();

  constructor(input) {
    input = `${input}`.trim();
    const slash = input.indexOf("/");
    if (slash === -1) {
      throw codedError(TypeError, "ERR_INVALID_MIME_SYNTAX", `The MIME syntax for "${input}" is invalid: missing "/"`);
    }
    const type = input.slice(0, slash).toLowerCase();
    let rest = input.slice(slash + 1);
    let subtype = rest;
    const semi = rest.indexOf(";");
    if (semi !== -1) {
      subtype = rest.slice(0, semi);
      rest = rest.slice(semi + 1);
    } else {
      rest = "";
    }
    subtype = subtype.trim().toLowerCase();
    if (!HTTP_TOKEN.test(type) || !HTTP_TOKEN.test(subtype)) {
      throw codedError(TypeError, "ERR_INVALID_MIME_SYNTAX", `The MIME syntax for "${input}" is invalid`);
    }
    this.#type = type;
    this.#subtype = subtype;
    this.#parseParams(rest);
  }

  #parseParams(str) {
    let i = 0;
    const n = str.length;
    while (i < n) {
      while (i < n && (str[i] === ";" || str[i] === " " || str[i] === "\t")) i++;
      if (i >= n) break;
      let name = "";
      while (i < n && str[i] !== "=" && str[i] !== ";") name += str[i++];
      name = name.trim().toLowerCase();
      if (str[i] !== "=") {
        while (i < n && str[i] !== ";") i++;
        continue;
      }
      i++; // skip '='
      let value = "";
      if (str[i] === '"') {
        i++;
        while (i < n && str[i] !== '"') {
          if (str[i] === "\\" && i + 1 < n) {
            value += str[i + 1];
            i += 2;
            continue;
          }
          value += str[i++];
        }
        i++; // closing quote
        while (i < n && str[i] !== ";") i++;
      } else {
        while (i < n && str[i] !== ";") value += str[i++];
        value = value.trim();
      }
      if (name && HTTP_TOKEN.test(name) && !this.#params.has(name)) this.#params._setRaw(name, value);
    }
  }

  get type() {
    return this.#type;
  }
  set type(value) {
    value = `${value}`.toLowerCase();
    if (!HTTP_TOKEN.test(value)) {
      throw codedError(TypeError, "ERR_INVALID_MIME_SYNTAX", `The MIME type "${value}" is invalid`);
    }
    this.#type = value;
  }
  get subtype() {
    return this.#subtype;
  }
  set subtype(value) {
    value = `${value}`.toLowerCase();
    if (!HTTP_TOKEN.test(value)) {
      throw codedError(TypeError, "ERR_INVALID_MIME_SYNTAX", `The MIME subtype "${value}" is invalid`);
    }
    this.#subtype = value;
  }
  get essence() {
    return `${this.#type}/${this.#subtype}`;
  }
  get params() {
    return this.#params;
  }
  toString() {
    return `${this.#type}/${this.#subtype}${this.#params._serialize()}`;
  }
  toJSON() {
    return this.toString();
  }
}

// ---- assembled export -------------------------------------------------------------------------

const util = {
  inherits,
  inspect,
  format,
  formatWithOptions,
  deprecate,
  promisify,
  callbackify,
  types,
  isArray: Array.isArray,
  isDate: types.isDate,
  isRegExp: types.isRegExp,
  isError: types.isNativeError,
  isFunction: (v) => typeof v === "function",
  isString: (v) => typeof v === "string",
  isNumber: (v) => typeof v === "number",
  isBoolean: (v) => typeof v === "boolean",
  isNull: (v) => v === null,
  isNullOrUndefined: (v) => v == null,
  isUndefined: (v) => v === undefined,
  isObject: (v) => v !== null && typeof v === "object",
  isPrimitive: (v) => v === null || (typeof v !== "object" && typeof v !== "function"),
  isBuffer: (v) => (typeof Buffer !== "undefined" && Buffer.isBuffer ? Buffer.isBuffer(v) : false),
  isSymbol: (v) => typeof v === "symbol",
  _extend: (target, source) => Object.assign(target, source),
  isDeepStrictEqual,
  log,
  debuglog,
  debug: debuglog,
  parseArgs,
  parseEnv,
  styleText,
  stripVTControlCharacters,
  toUSVString,
  diff,
  getSystemErrorName,
  getSystemErrorMessage,
  getSystemErrorMap,
  aborted,
  transferableAbortController,
  transferableAbortSignal,
  getCallSite,
  getCallSites,
  _errnoException,
  _exceptionWithHostPort,
  MIMEType,
  MIMEParams,
  TextEncoder: globalThis.TextEncoder,
  TextDecoder: globalThis.TextDecoder,
};

__builtins.set("util", util);
