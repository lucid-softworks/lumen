// Shared only inside the bootstrap closure. Bind call before user code can
// replace it, so internal callers pass the receiver as the first argument.
const primordials = (() => {
  const uncurry = (fn) => Function.prototype.call.bind(fn);
  return Object.freeze({
    ArrayIsArray: Array.isArray,
    ArrayPrototypeJoin: uncurry(Array.prototype.join),
    ArrayPrototypeSlice: uncurry(Array.prototype.slice),
    ObjectDefineProperty: Object.defineProperty,
    ObjectGetPrototypeOf: Object.getPrototypeOf,
    ObjectSetPrototypeOf: Object.setPrototypeOf,
    Set,
    SetPrototypeAdd: uncurry(Set.prototype.add),
    SetPrototypeDelete: uncurry(Set.prototype.delete),
    SetPrototypeForEach: uncurry(Set.prototype.forEach),
    TypeError,
    WeakMap,
    WeakMapPrototypeGet: uncurry(WeakMap.prototype.get),
    WeakMapPrototypeSet: uncurry(WeakMap.prototype.set),
  });
})();

// Gives a constructor function the parent, methods and accessors of a class body. Older packages
// run the Node constructors on their own instance with `Base.call(this)` and `util.inherits`,
// which a class constructor rejects.
function defineMethods(constructor, methods) {
  constructor.prototype = methods.prototype;
  primordials.ObjectDefineProperty(constructor.prototype, "constructor", { value: constructor });
  primordials.ObjectSetPrototypeOf(constructor, primordials.ObjectGetPrototypeOf(methods));
}
