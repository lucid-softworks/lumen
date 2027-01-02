//! How `util.format` and the console render their arguments. The global console's own routing is
//! covered next to its captured sinks in `src/tests.rs`.

use lumen_runtime::Runtime;

fn run(source: &str) {
    let source = format!(
        r#"
        import assert from "node:assert";
        import util from "node:util";
        const lines = [];
        const sink = {{ write: (text) => {{ lines.push(text.replace(/\n$/, "")); return true; }} }};
        const logger = new console.Console(sink, sink);
        const logged = (...args) => {{
            lines.length = 0;
            logger.log(...args);
            assert.strictEqual(util.format(...args), lines[0]);
            return lines[0];
        }};
        {source}
        "#
    );
    let mut runtime = Runtime::new();
    runtime
        .eval_module(&source, "console-log-format.mjs")
        .unwrap_or_else(|error| panic!("{error:?}"));
}

#[test]
fn placeholders_are_substituted() {
    run(r#"
        assert.strictEqual(logged("value=%s count=%d", "ok", 3), "value=ok count=3");
        assert.strictEqual(logged("%cred %cgreen", "color:red", "color:green"), "red green");
        assert.strictEqual(logged("%s %s", "a"), "a %s");
        assert.strictEqual(logged("100%", 1), "100% 1");
        assert.strictEqual(logged("%%", 1), "% 1");
        assert.strictEqual(logged("%s", 1, "b", { c: 1 }), "1 b { c: 1 }");
        assert.strictEqual(logged("%s %O", "a", "b"), "a 'b'");
        assert.strictEqual(logged("%d %i %f", Symbol("s"), Symbol("s"), Symbol("s")), "NaN NaN NaN");
        assert.strictEqual(logged("%s %d", -0, -0), "-0 -0");
        assert.strictEqual(logged("%s %d %i", 1n, 2n, 3n), "1n 2n 3n");
    "#);
}

#[test]
fn string_placeholder_prefers_a_custom_to_string() {
    run(r#"
        class Named { toString() { return "named"; } }
        class Child extends Named {}
        class Plain { x = 1; }
        assert.strictEqual(logged("%s %s", new Named(), new Child()), "named named");
        assert.strictEqual(logged("%s", { toString: () => "own" }), "own");
        class Converts { [Symbol.toPrimitive](hint) { return `as ${hint}`; } }
        assert.strictEqual(logged("%s %s", new Converts(), new (class extends Converts {})()), "as string as string");
        assert.strictEqual(logged("%s", new (class extends Date { [Symbol.toPrimitive]() { return "day"; } })(0)), "day");
        assert.strictEqual(logged("%s", new Proxy({ toString: null, [Symbol.toPrimitive]: () => "own" }, {})), "own");
        assert.strictEqual(logged("%s", new Date(0)), "1970-01-01T00:00:00.000Z");
        assert.strictEqual(logged("%s", new Plain()), "Plain { x: 1 }");
        assert.strictEqual(logged("%s", { a: 1 }), "{ a: 1 }");
    "#);
}

#[test]
fn values_are_joined_and_inspected() {
    run(r#"
        assert.strictEqual(logged("", { a: 1 }), " { a: 1 }");
        assert.strictEqual(logged({ a: "it's" }, "b"), `{ a: "it's" } b`);
        assert.strictEqual(logged(["a\nb", -0]), "[ 'a\\nb', -0 ]");
        assert.strictEqual(logged(new Uint8Array([1, 2])), "Uint8Array(2) [ 1, 2 ]");
        assert.strictEqual(logged({ [Symbol("k")]: 1 }), "{ Symbol(k): 1 }");
        assert.ok(logged(Array(120).fill(0)).endsWith("0,\n  ... 20 more items\n]"));
        assert.strictEqual(logged([1, , 3, , ,]), "[ 1, <1 empty item>, 3, <2 empty items> ]");
        assert.strictEqual(logged(Object.assign([, 2], { 1.5: "x" })), "[ <1 empty item>, 2, '1.5': 'x' ]");
    "#);
}

#[test]
fn printing_an_object_does_not_run_its_getters() {
    run(r#"
        const value = {
            get a() { throw new Error("getter ran"); },
            set b(v) {},
            get c() { throw new Error("getter ran"); },
            set c(v) {},
        };
        assert.strictEqual(logged(value), "{ a: [Getter], b: [Setter], c: [Getter/Setter] }");

        const ran = () => { throw new Error("getter ran"); };
        const withGetter = (object, key, more) => Object.defineProperty(object, key, { enumerable: true, get: ran, ...more });
        assert.strictEqual(logged({ get constructor() { return ran(); } }), "{ constructor: [Getter] }");
        assert.strictEqual(logged(Object.create({ get constructor() { return ran(); } })), "{}");
        assert.strictEqual(logged(withGetter(new Uint8Array(1), "constructor", { enumerable: false })), "Uint8Array(1) [ 0 ]");
        assert.strictEqual(logged(withGetter([], 0)), "[ [Getter] ]");
        assert.strictEqual(logged(withGetter([1, 2], 1, { set() {} })), "[ 1, [Getter/Setter] ]");
        assert.ok(logged(withGetter(Array(150).fill(0), 1)).startsWith("[\n  0,\n  [Getter],\n  0,"));
        assert.ok(logged(withGetter(new Error("message"), "stack")).includes("Error: message"));

        class Loud extends Date { getTime() { return ran(); } toISOString() { return ran(); } }
        assert.ok(logged(new Loud(0)).includes("1970-01-01T00:00:00.000Z"));
        assert.strictEqual(logged(Object.create(Date.prototype), Object.create(RegExp.prototype)), "Date {} RegExp {}");

        class Unnamed { static get name() { return ran(); } }
        assert.strictEqual(logged(new Unnamed()), "{}");
        assert.strictEqual(logged(Unnamed), "[Function (anonymous)]");
        assert.strictEqual(logged(new (class { static name = Symbol("s"); })()), "Symbol(s) {}");
        const unreadable = Object.defineProperties(new Error("m"), { stack: { value: undefined }, name: { value: Symbol("n") } });
        assert.strictEqual(logged(unreadable), "Symbol(n): m");
        assert.strictEqual(logged(withGetter(unreadable, "message")), "Symbol(n)");
    "#);
}

#[test]
fn printing_a_proxy_shows_its_target_without_running_traps() {
    // Expected strings are the output of Node.js 26.15.1.
    run(r#"
        const ran = () => { throw new Error("trap ran"); };
        const traps = new Proxy({}, { get: ran });
        const cases = [
            [{ a: 1 }, "{ a: 1 }"],
            [[1, 2], "[ 1, 2 ]"],
            [new Map([[1, 2]]), "Map(1) { 1 => 2 }"],
            [new Uint8Array([1]), "Uint8Array(1) [ 1 ]"],
            [new Date(0), "1970-01-01T00:00:00.000Z"],
            [/a/g, "/a/g"],
            [function named() {}, "[Function: named]"],
            [new (class Foo { x = 1; })(), "Foo { x: 1 }"],
        ];
        for (const [target, text] of cases) {
            assert.strictEqual(logged(new Proxy(target, traps)), `Proxy(${text})`);
            assert.strictEqual(logged({ p: new Proxy(new Proxy(target, traps), traps) }), `{ p: Proxy(Proxy(${text})) }`);
        }
        assert.strictEqual(logged("%s", new Proxy({ a: 1 }, traps)), "Proxy({ a: 1 })");
        assert.strictEqual(util.inspect({ p: new Proxy({ a: 1 }, traps) }, { depth: 0 }), "{ p: Proxy([Object]) }");

        // Unlike Node.js 26.15.1, Lumen avoids throwing for a proxied URLSearchParams.
        const params = new Proxy(new URLSearchParams("a=1"), traps);
        assert.doesNotThrow(() => logged(params));
        assert.doesNotThrow(() => logged("%s", params));

        // These are plain objects in Node, so they have no label.
        const { default: vm } = await import("node:vm");
        const { WASI } = await import("node:wasi");
        assert.strictEqual(logged(vm.runInNewContext("globalThis", { a: 1 })), "{ a: 1 }");
        assert.ok(!logged(process.env).startsWith("Proxy"));
        assert.ok(!logged(new WASI({ version: "preview1" }).wasiImport).startsWith("Proxy"));

        const { proxy, revoke } = Proxy.revocable([], {});
        const outer = new Proxy(proxy, {});
        revoke();
        assert.strictEqual(logged(outer), "Proxy(<Revoked Proxy>)");
        assert.strictEqual(logged(proxy, { proxy }), "<Revoked Proxy> { proxy: <Revoked Proxy> }");
        assert.strictEqual(logged("%s", proxy), "<Revoked Proxy>");
    "#);
}

#[test]
fn custom_inspect_methods_are_called_like_in_node() {
    run(r#"
        const custom = util.inspect.custom;
        // The example from Node's documentation.
        class Box {
            constructor(value) { this.value = value; }
            [custom](depth, options, inspect) {
                if (depth < 0) return options.stylize("[Box]", "special");
                const newOptions = Object.assign({}, options, { depth: options.depth === null ? null : options.depth - 1 });
                return `${options.stylize("Box", "special")}< ${inspect(this.value, newOptions)} >`;
            }
        }
        assert.strictEqual(logged(new Box(true)), "Box< true >");
        assert.strictEqual(logged(new Box("x")), "Box< 'x' >");
        assert.strictEqual(logged({ a: { b: { c: new Box(1) } } }), "{ a: { b: { c: [Box] } } }");
        assert.strictEqual(logged(new Box({ a: { b: { c: {} } } })), "Box< { a: { b: [Object] } } >");
        assert.strictEqual(util.inspect(new Box({ a: { b: { c: 1 } } }), { depth: null }), "Box< { a: { b: { c: 1 } } } >");
        assert.strictEqual(util.inspect(new Box(1), { customInspect: false }), "Box { value: 1 }");
        assert.doesNotThrow(() => logged(Box.prototype));

        const returning = (value) => ({ [custom]: () => value });
        assert.strictEqual(logged(returning({ id: 1, name: "x" })), "{ id: 1, name: 'x' }");
        assert.strictEqual(logged({ k: returning("x") }), "{ k: x }");
        assert.strictEqual(logged(returning(undefined), returning(null), returning(-0)), "undefined null -0");
        assert.ok(logged({ a: 1, [custom]() { return this; } }).startsWith("{\n  a: 1,\n  "));
        assert.strictEqual(logged(class { static [custom]() { return "static"; } }), "static");

        // The method still sees the proxy it was called on.
        const target = { n: 1, [custom]() { return `n=${this.n}`; } };
        assert.strictEqual(logged(new Proxy(target, { get: (object, key) => key === "n" ? 2 : object[key] })), "n=2");
    "#);
}

#[test]
fn headers_hide_storage_and_preserve_field_spelling() {
    run(r#"
        const h = new Headers({ X: "1" });
        assert.deepStrictEqual(Object.keys(h), []);
        assert.strictEqual(JSON.stringify(h), "{}");
        assert.strictEqual(logged(h), "Headers { X: '1' }");
        h.append("x", "2");
        h.set("X-Test", "abc");
        assert.strictEqual(util.inspect(h), "Headers { X: '1, 2', 'X-Test': 'abc' }");
        h.delete("x");
        h.delete("x-test");
        assert.strictEqual(logged(h), "Headers {}");
    "#);
}

#[test]
fn url_search_params_show_the_current_pairs_in_order() {
    // Expected values come from Node.js 26.15.1.
    run(r#"
        assert.strictEqual(logged(new URLSearchParams()), "URLSearchParams {}");
        const url = new URL("https://example.com/?a=1");
        const params = url.searchParams;
        assert.strictEqual(logged(params), "URLSearchParams { 'a' => '1' }");
        url.search = "?a=first+value&a=%27&x=%0A";
        assert.strictEqual(util.inspect(params), "URLSearchParams { 'a' => 'first value', 'a' => \"'\", 'x' => '\\n' }");
        assert.strictEqual(util.inspect({ params }, { depth: 0 }), "{ params: [Object] }");
        class Query extends URLSearchParams {}
        const query = new Query("a=1&b=2");
        assert.strictEqual(logged("%s", params), "a=first+value&a=%27&x=%0A");
        assert.strictEqual(logged("%s", query), "a=1&b=2");
        assert.strictEqual(util.inspect(query, { breakLength: 22 }), "Query { 'a' => '1', 'b' => '2' }");
        assert.strictEqual(util.inspect(query, { breakLength: 21 }), "Query {\n  'a' => '1',\n  'b' => '2' }");
    "#);
}

#[test]
fn inspecting_params_does_not_call_accessors() {
    // Node.js 26.15.1 does not read user-defined _list properties.
    run(r#"
        const params = new URLSearchParams("a=1");
        Object.defineProperty(params, "_list", { get() { throw Error("read _list"); } });
        assert.doesNotThrow(() => logged(params));
        assert.doesNotThrow(() => logged("%s", params));
    "#);
}

#[test]
fn url_inspection_preserves_visible_components() {
    // Expected values come from Node.js 26.15.1, except for the accessor case below.
    run(r#"
        const url = new URL("http://example.org/?a=1");
        const first = "URL { href: 'http://example.org/?a=1', origin: 'http://example.org', protocol: 'http:', username: '', password: '', host: 'example.org', hostname: 'example.org', port: '', pathname: '/', search: '?a=1', searchParams: URLSearchParams { 'a' => '1' }, hash: '' }";
        assert.strictEqual(util.inspect(url, { breakLength: 1000 }), first);
        assert.strictEqual(logged("%s", url), url.href);
        assert.strictEqual(util.inspect({ url }, { depth: 0 }), "{ url: URL {} }");
        assert.strictEqual(Object.keys(url).length, 0);
        const params = url.searchParams;
        params.set("a", "2");
        const after = first.replaceAll("a=1", "a=2").replace("'a' => '1'", "'a' => '2'");
        assert.strictEqual(util.inspect(url, { breakLength: 1000 }), after);
        // Unlike Node.js 26.15.1, Lumen intentionally avoids calling an overridden href getter.
        url.extra = "user";
        Object.defineProperty(url, "href", { get() { throw Error("read href"); } });
        Object.defineProperty(url, "extra", { get() { throw Error("read extra"); }, enumerable: true });
        assert.strictEqual(util.inspect(url, { breakLength: 1000 }), after);
        assert.doesNotThrow(() => logged("%s", url));
        class Child extends URL {}
        assert.strictEqual(util.inspect(new Child("http://example.org/?a=1"), { breakLength: 1000 }), first.replace("URL", "Child"));
        url[util.inspect.custom] = () => "custom";
        assert.strictEqual(logged(url), "custom");
    "#);
}
