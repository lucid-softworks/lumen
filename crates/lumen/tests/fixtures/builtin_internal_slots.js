function check(condition, message) {
    if (!condition) throw new Error(message);
}

function rejectsType(action) {
    let error;
    try { action(); } catch (e) { error = e; }
    check(error instanceof TypeError, "expected TypeError for an incompatible receiver");
}

function poison(object, key) {
    Object.defineProperty(object, key, {
        get() { throw new Error("read public " + key); },
    });
}

function testBufferSlots() {
    class BufferSubclass extends ArrayBuffer {}
    class SharedBufferSubclass extends SharedArrayBuffer {}
    class ViewSubclass extends DataView {}
    const buffer = new BufferSubclass(4, { maxByteLength: 8 });
    const shared = new SharedBufferSubclass(4, { maxByteLength: 8 });
    const view = new ViewSubclass(buffer, 1);
    const sharedView = new DataView(shared, 1);
    const arrayBufferGetter = Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, "maxByteLength").get;

    for (const value of [buffer, shared, view, sharedView, new Uint8Array(1).buffer]) {
        check(Reflect.ownKeys(value).length === 0, "fresh buffer or DataView has own keys");
    }

    poison(buffer, "__abMaxByteLength");
    poison(buffer, "__abResizable");
    poison(buffer, "maxByteLength");
    poison(buffer, "resizable");
    poison(view, "__dv_buffer");
    poison(shared, "__sab_id");
    poison(shared, "growable");
    poison(shared, "__abResizable");
    buffer.resize(6);
    shared.grow(6);
    check(new DataView(buffer, 2).byteLength === 4, "view ignores public resizable getter");
    check(view.byteLength === 5 && view.buffer === buffer, "view retains its ArrayBuffer");
    check(sharedView.byteLength === 5 && sharedView.buffer === shared, "view follows shared growth");
    sharedView.setUint8(0, 42);
    check(new Uint8Array(shared.slice())[1] === 42, "shared slice uses the original backing");
    view.setUint8(0, 37);
    const moved = buffer.transfer(7);
    check(buffer.detached && view.buffer === buffer, "detached buffer identity is preserved");
    check(moved.resizable && moved.maxByteLength === 8, "transfer preserves internal metadata");
    check(new Uint8Array(moved)[1] === 37, "transfer copies bytes");

    const fake = { __abMaxByteLength: 8, __abResizable: true, __dv_buffer: moved, length: 1, 0: 9 };
    rejectsType(() => new DataView(fake));
    rejectsType(() => arrayBufferGetter.call(fake));
    rejectsType(() => ArrayBuffer.prototype.resize.call(new Proxy(moved, {}), 4));
    rejectsType(() => DataView.prototype.getUint8.call(new Proxy(view, {}), 0));
    check(new Uint8Array(fake)[0] === 9, "a forged buffer remains an array-like object");
    check(ArrayBuffer.isView(view) && !ArrayBuffer.isView(fake), "isView checks the real brand");
    return "ok";
}

async function testDisposableSlots() {
    class StackSubclass extends DisposableStack {}
    class AsyncStackSubclass extends AsyncDisposableStack {}
    const stack = new StackSubclass();
    const asyncStack = new AsyncStackSubclass();
    const fake = { __ds_kind: "sync", __ds_disposed: true };
    let order = "";
    rejectsType(() => DisposableStack.prototype.defer.call(fake, () => {}));
    rejectsType(() => DisposableStack.prototype.defer.call(new Proxy(stack, {}), () => {}));
    for (const value of [stack, asyncStack]) {
        check(Reflect.ownKeys(value).length === 0, "fresh stack has own keys");
        poison(value, "__ds");
        poison(value, "__ds_kind");
        poison(value, "__ds_disposed");
        Object.freeze(value);
    }
    const push = Array.prototype.push;
    const index = Object.getOwnPropertyDescriptor(Array.prototype, "0");
    Array.prototype.push = () => { throw new Error("used a public push method"); };
    Object.defineProperty(Array.prototype, "0", {
        configurable: true,
        set() { throw new Error("used an inherited array setter"); },
    });
    try {
        stack.defer(() => { order += "a"; });
        asyncStack.defer(async () => { order += "c"; });
    } finally {
        Array.prototype.push = push;
        if (index) Object.defineProperty(Array.prototype, "0", index);
        else delete Array.prototype[0];
    }
    stack.defer(() => { order += "b"; });
    asyncStack.defer(() => { order += "d"; });
    const moved = stack.move();
    const asyncMoved = asyncStack.move();
    check(stack.disposed && asyncStack.disposed, "move disposes frozen source stacks");
    stack.dispose();
    await asyncStack.disposeAsync();
    moved.dispose();
    await asyncMoved.disposeAsync();
    check(order === "badc" && moved.disposed && asyncMoved.disposed, "move preserves LIFO disposal");
    let rejected = false;
    try {
        await AsyncDisposableStack.prototype.disposeAsync.call(new Proxy(asyncMoved, {}));
    } catch (error) {
        rejected = error instanceof TypeError;
    }
    check(rejected, "async brand failures reject");
    const reentrant = new DisposableStack();
    let destination;
    const resource = {
        get [Symbol.dispose]() {
            destination = reentrant.move();
            return () => { order += "unexpected"; };
        },
    };
    check(reentrant.use(resource) === resource, "reentrant registration returns the resource");
    destination.dispose();
    check(order === "badc", "a move during registration does not transfer a late disposer");
    return "ok";
}

function testIntlSlots() {
    const cases = [
        ["Locale", {}, "__locale_tag", function () { return this.toString(); }, "en-US"],
        ["Collator", {}, "__co", function () { return this.compare("a", "b"); }, -1],
        ["DateTimeFormat", { timeZone: "UTC", year: "numeric" }, "__dtf", function () { return this.format(0); }, "1970"],
        ["DisplayNames", { type: "language" }, "__dn", function () { return this.of("en"); }, "English"],
        ["DurationFormat", { style: "short" }, "__df", function () { return this.format({ seconds: 2 }); }, "2 sec"],
        ["ListFormat", {}, "__lf", function () { return this.format(["a", "b"]); }, "a and b"],
        ["NumberFormat", {}, "__nf", function () { return this.format(2345); }, "2,345"],
        ["PluralRules", {}, "__pr", function () { return this.select(1); }, "one"],
        ["RelativeTimeFormat", {}, "__rtf", function () { return this.format(2, "day"); }, "in 2 days"],
        ["Segmenter", {}, "__sg", function () { return this.resolvedOptions().granularity; }, "grapheme"],
    ];
    for (const [name, options, marker, observe, expected] of cases) {
        const Service = Intl[name];
        class Subclass extends Service {}
        const value = new Subclass("en-US", options);
        check(Reflect.ownKeys(value).length === 0, name + " has own keys");
        poison(value, marker);
        Object.freeze(value);
        check(observe.call(value) === expected, name + " ignored its slot");
        rejectsType(() => observe.call(new Proxy(value, {})));
        const fake = Object.create(Service.prototype);
        fake[marker] = true;
        rejectsType(() => observe.call(fake));
    }

    const locale = new Intl.Locale("en-US");
    locale.toString = () => { throw new Error("coerced a genuine Locale"); };
    check(new Intl.Locale(locale).baseName === "en-US", "Locale clone reads internal state");
    check(Intl.getCanonicalLocales([locale])[0] === "en-US", "locale list recognizes its brand");

    for (const [Ctor, name] of [
        [Intl.Collator, "compare"], [Intl.NumberFormat, "format"], [Intl.DateTimeFormat, "format"],
    ]) {
        const value = Object.freeze(new Ctor("en-US"));
        check(value[name] === value[name], "frozen formatter caches its bound function");
        check(Reflect.ownKeys(value).length === 0, "bound function did not become a property");
    }

    for (const Ctor of [Intl.NumberFormat, Intl.DateTimeFormat]) {
        const legacy = Object.create(Ctor.prototype);
        check(Ctor.call(legacy, "en-US") === legacy, "legacy receiver survives unwrapping");
        const keys = Reflect.ownKeys(legacy);
        check(keys.length === 1 && typeof keys[0] === "symbol", "legacy symbol remains an own key");
        check(typeof legacy.format === "function", "legacy formatter is callable");
        check(legacy.resolvedOptions().locale === "en-US", "legacy options use the genuine instance");
        rejectsType(() => legacy.formatToParts(1));
    }

    const segments = new Intl.Segmenter("en-US").segment("abc");
    check(Reflect.ownKeys(segments).length === 0, "Segments has own keys");
    poison(segments, "__seg_records");
    const record = segments.containing(0);
    record.segment = "changed";
    check(segments.containing(0).segment === "a", "public records do not mutate internal state");
    check([...segments].map(record => record.segment).join("") === "abc", "Segments still iterates");
    rejectsType(() => segments.containing.call(new Proxy(segments, {}), 0));
    const iterator = Object.freeze(segments[Symbol.iterator]());
    check(Reflect.ownKeys(iterator).length === 0, "segment iterator has own keys");
    check(Object.prototype.toString.call(iterator) === "[object Segmenter String Iterator]", "iterator tag");
    check(iterator.next().value.segment === "a", "frozen segment iterator starts");
    check(iterator.next().value.segment === "b", "frozen segment iterator advances");
    check(iterator.next().value.segment === "c" && iterator.next().done, "segment iterator exhausts");
    check(iterator.next().done, "exhaustion is permanent");
    rejectsType(() => iterator.next.call(new Proxy(iterator, {})));
    return "ok";
}
