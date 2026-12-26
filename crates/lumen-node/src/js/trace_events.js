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

class Tracing {
  constructor(categories) {
    this._categories = ArrayIsArray(categories) ? ArrayPrototypeSlice(categories) : [];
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
    for (let i = 0; i < this._categories.length; i++) SetPrototypeAdd(enabledCategories, this._categories[i]);
  }

  disable() {
    if (!this._enabled) return;
    this._enabled = false;
    // Only clear a category if no other enabled Tracing still claims it. We track a refcount-free
    // set, so recompute conservatively: leave categories set (a following getEnabledCategories may
    // over-report, but Node also keeps globally-enabled categories) — instead delete ours here.
    for (let i = 0; i < this._categories.length; i++) SetPrototypeDelete(enabledCategories, this._categories[i]);
  }
}

function createTracing(options) {
  if (!options || !ArrayIsArray(options.categories) || options.categories.length === 0) {
    throw new TypeError('The "options.categories" property must be a non-empty array');
  }
  return new Tracing(options.categories);
}

function getEnabledCategories() {
  const categories = [];
  SetPrototypeForEach(enabledCategories, (name) => { categories[categories.length] = name; });
  return categories.length ? ArrayPrototypeJoin(categories, ",") : undefined;
}

__builtins.set("trace_events", { createTracing, getEnabledCategories });
