// Legacy domains share the engine's context snapshots with AsyncLocalStorage. Resource metadata
// is observed lazily, so applications that never use domains keep promise hooks disabled.
const EventEmitter = __builtins.get("events");
const { AsyncLocalStorage, createHook } = __builtins.get("async_hooks");
const initialFrame = { stack: [], active: null };
const context = new AsyncLocalStorage({ defaultValue: initialFrame });
let activated = false;

function frame() {
  return context.getStore();
}

function parentFrame(current) {
  let index = current.stack.length;
  while (index > 0 && current.stack[index - 1] === current.active) index--;
  const stack = current.stack.slice(0, index);
  return { stack, active: stack.length ? stack[stack.length - 1] : null };
}

function markError(error, domain, thrown) {
  if ((typeof error === "object" && error !== null) || typeof error === "function") {
    Object.defineProperty(error, "domain", {
      value: domain, writable: true, configurable: true,
    });
    error.domainThrown = thrown;
  }
}

function activate() {
  if (activated) return;
  activated = true;
  EventEmitter.usingDomains = true;

  const initialize = EventEmitter.init;
  EventEmitter.init = function (options) {
    Object.defineProperty(this, "domain", {
      value: this instanceof Domain ? null : frame().active,
      writable: true,
      configurable: true,
    });
    return initialize.call(this, options);
  };

  const emit = EventEmitter.prototype.emit;
  EventEmitter.prototype.emit = function (type, ...args) {
    const domain = this.domain;
    if (!domain || this === process || (type === "error" && this.listenerCount(type) > 0)) {
      return Reflect.apply(emit, this, [type, ...args]);
    }
    if (type === "error") {
      const error = args[0] || new Error("Unhandled 'error' event");
      markError(error, domain, false);
      if (error && typeof error === "object") error.domainEmitter = this;
      context.run(parentFrame(frame()), () => domain.emit("error", error));
      return false;
    }
    domain.enter();
    const result = Reflect.apply(emit, this, [type, ...args]);
    domain.exit();
    return result;
  };

  createHook({
    init(id, type, trigger, resource) {
      const active = frame().active;
      // Hooks can become active after an existing promise was frozen. Its captured context
      // still propagates even when a public domain property cannot be attached.
      if (active && Object.isExtensible(resource)) {
        Object.defineProperty(resource, "domain", {
          value: active, writable: true, configurable: true,
        });
      }
    },
  }).enable();
}

class Domain extends EventEmitter {
  constructor() {
    activate();
    super();
    this.members = [];
  }

  enter() {
    const stack = [...frame().stack, this];
    context.enterWith({ stack, active: this });
  }

  exit() {
    const current = frame();
    const index = current.stack.lastIndexOf(this);
    if (index === -1) return;
    const stack = current.stack.slice(0, index);
    context.enterWith({ stack, active: stack[stack.length - 1] });
  }

  run(callback, ...args) {
    this.enter();
    // A synchronous throw stays catchable by the caller. If it escapes an asynchronous
    // callback, the runtime routes it to the domain before restoring that callback's context.
    const result = Reflect.apply(callback, this, args);
    this.exit();
    return result;
  }

  bind(callback) {
    const domain = this;
    function bound(...args) {
      domain.enter();
      const result = Reflect.apply(callback, this, args);
      domain.exit();
      return result;
    }
    Object.defineProperty(bound, "domain", {
      value: this, writable: true, configurable: true,
    });
    return bound;
  }

  intercept(callback) {
    const domain = this;
    return function intercepted(error, ...args) {
      if (error instanceof Error) {
        markError(error, domain, false);
        error.domainBound = callback;
        domain.emit("error", error);
        return;
      }
      domain.enter();
      const result = Reflect.apply(callback, this, args);
      domain.exit();
      return result;
    };
  }

  add(emitter) {
    if (emitter.domain === this) return;
    if (emitter.domain) emitter.domain.remove(emitter);
    if (emitter instanceof Domain) {
      for (let parent = this.domain; parent; parent = parent.domain) {
        if (parent === emitter) return;
      }
    }
    Object.defineProperty(emitter, "domain", {
      value: this, writable: true, configurable: true,
    });
    this.members.push(emitter);
  }

  remove(emitter) {
    emitter.domain = null;
    const index = this.members.indexOf(emitter);
    if (index !== -1) this.members.splice(index, 1);
  }

  _errorHandler(error) {
    markError(error, this, true);
    const parent = parentFrame(frame());
    const outer = this.domain || parent.active;
    if (this.listenerCount("error") === 0) {
      return outer && outer !== this ? outer._errorHandler(error) : false;
    }
    try {
      context.run(parent, () => this.emit("error", error));
    } catch (handlerError) {
      if (!outer || outer === this) throw handlerError;
      return outer._errorHandler(handlerError);
    }
    context.enterWith({ stack: [], active: null });
    return true;
  }
}

function create() {
  return new Domain();
}

const domainModule = { Domain, create, createDomain: create };
Object.defineProperties(domainModule, {
  active: {
    enumerable: true,
    get: () => frame().active,
    set: active => context.enterWith({ ...frame(), active }),
  },
  _stack: { enumerable: true, get: () => frame().stack },
});
Object.defineProperty(process, "domain", {
  enumerable: true,
  configurable: true,
  get: () => frame().active,
  set: active => context.enterWith({ ...frame(), active }),
});
__asyncContext.setDomainErrorHandler((error, promise) => {
  if (promise && promise.domain instanceof Domain) {
    return context.run(initialFrame, () => promise.domain.emit("error", error));
  }
  const domain = frame().active;
  return domain instanceof Domain ? domain._errorHandler(error) : false;
});

__builtins.set("domain", domainModule);
