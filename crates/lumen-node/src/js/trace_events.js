// node:trace_events — the trace-category toggle API. lumen has no V8 trace-event recorder to feed,
// so enable()/disable() are a real state recorder (they track which categories are "on" and
// getEnabledCategories() reflects them) but no trace records are actually emitted anywhere. This is
// an honest no-op recorder: category bookkeeping works, output does not exist.

// The set of currently-enabled categories, aggregated across all live Tracing objects.
const {
  ArrayIsArray, ArrayPrototypeJoin, ArrayPrototypeSlice,
  Set, SetPrototypeAdd, SetPrototypeDelete, SetPrototypeForEach, TypeError,
} = primordials;
const enabledCategories = new Set();
const categoryCounts = Object.create(null);

class Tracing {
  constructor(categories) {
    this._categories = categories;
    this._enabled = false;
  }

  get categories() {
    return ArrayPrototypeJoin(this._categories, ",");
  }

  get enabled() {
    return this._enabled;
  }

  enable() {
    if (this._enabled) return;
    this._enabled = true;
    for (let i = 0; i < this._categories.length; i++) {
      const name = this._categories[i];
      const count = categoryCounts[name] || 0;
      if (count === 0) SetPrototypeAdd(enabledCategories, name);
      categoryCounts[name] = count + 1;
    }
  }

  disable() {
    if (!this._enabled) return;
    this._enabled = false;
    for (let i = 0; i < this._categories.length; i++) {
      const name = this._categories[i];
      if (--categoryCounts[name] === 0) {
        delete categoryCounts[name];
        SetPrototypeDelete(enabledCategories, name);
      }
    }
  }
}

function createTracing(options) {
  if (options === null || typeof options !== "object" || ArrayIsArray(options)) {
    throw Object.assign(new TypeError('The "options" argument must be of type object'), {
      code: "ERR_INVALID_ARG_TYPE",
    });
  }
  const input = options.categories;
  if (!ArrayIsArray(input)) {
    throw Object.assign(new TypeError('The "options.categories" property must be an instance of Array'), {
      code: "ERR_INVALID_ARG_TYPE",
    });
  }
  if (input.length === 0) {
    throw Object.assign(new TypeError("At least one category is required"), {
      code: "ERR_TRACE_EVENTS_CATEGORY_REQUIRED",
    });
  }
  const categories = ArrayPrototypeSlice(input);
  for (let i = 0; i < categories.length; i++) {
    if (typeof categories[i] !== "string") {
      throw Object.assign(new TypeError(`The "options.categories[${i}]" property must be of type string`), {
        code: "ERR_INVALID_ARG_TYPE",
      });
    }
  }
  return new Tracing(categories);
}

function getEnabledCategories() {
  const categories = [];
  SetPrototypeForEach(enabledCategories, (name) => { categories[categories.length] = name; });
  return categories.length ? ArrayPrototypeJoin(categories, ",") : undefined;
}

__builtins.set("trace_events", { createTracing, getEnabledCategories });
