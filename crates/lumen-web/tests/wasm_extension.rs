use lumen_host::{install, Completion, Engine};

fn eval(engine: &mut Engine, script: &str) -> String {
    match engine.eval(script, false).unwrap() {
        Completion::Value(value) => value,
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}

#[test]
fn standalone_wasm_preserves_host_globals_and_isolates_stores() {
    let mut first = Engine::new();
    let mut second = Engine::new();
    for (engine, size) in [(&mut first, 1924), (&mut second, 3)] {
        assert_eq!(
            eval(engine, "globalThis.fetch = 42; typeof WebAssembly"),
            "undefined"
        );
        install(engine, &[lumen_web::wasm_extension()]);
        assert_eq!(
            eval(
                engine,
                "fetch === 42 && typeof __wasm === 'undefined' && typeof Response === 'undefined'"
            ),
            "true"
        );
        eval(
            engine,
            &format!("var table = new WebAssembly.Table({{element:'anyfunc',initial:{size}}});"),
        );
        eval(
            engine,
            r#"
            var memory = new WebAssembly.Memory({initial:1});
            var bytes = Uint8Array.of(0,97,115,109,1,0,0,0);
            // Import env.t as a funcref table and export it as t.
            var mod = new WebAssembly.Module(Uint8Array.of(
                ...bytes, 2,11,1,3,101,110,118,1,116,1,112,0,1, 7,5,1,1,116,1,0
            ));
            var linked = new WebAssembly.Instance(mod, {env:{t:table}});
            if (linked.exports.t.length !== table.length) throw Error("table import");
            var ready = false;
            WebAssembly.instantiate(bytes, {env:{__indirect_function_table:table}})
                .then(({instance}) => { ready = instance instanceof WebAssembly.Instance; });
        "#,
        );
        engine.run_microtasks();
        assert_eq!(eval(engine, "ready"), "true");
    }
    eval(&mut first, "memory.grow(1)");
    assert_eq!(
        eval(&mut first, "[table.length,memory.buffer.byteLength].join()"),
        "1924,131072"
    );
    assert_eq!(
        eval(
            &mut second,
            "[table.length,memory.buffer.byteLength].join()"
        ),
        "3,65536"
    );
}

#[test]
fn child_realms_install_independently_and_preserve_instances() {
    let mut engine = Engine::new();
    install(&mut engine, &[lumen_web::wasm_extension()]);
    // Import env.f and re-export it as f. All three realms allocate address zero.
    let setup = r#"
        var original = WebAssembly;
        var bytes = Uint8Array.of(
            0,97,115,109,1,0,0,0, 1,5,1,96,0,1,127,
            2,9,1,3,101,110,118,1,102,0,0, 7,5,1,1,102,0,0
        );
        var instance = new WebAssembly.Instance(new WebAssembly.Module(bytes),
            {env:{f:()=>answer}});
        var g = new WebAssembly.Global({value:'i32',mutable:true},answer);
    "#;
    eval(
        &mut engine,
        "var answer = 42; var a = $262.createRealm(), b = $262.createRealm()",
    );
    eval(&mut engine, setup);
    for (name, answer) in [("a", 7), ("b", 9)] {
        assert_eq!(
            eval(
                &mut engine,
                &format!("{name}.evalScript('typeof WebAssembly')")
            ),
            "undefined"
        );
        // Browser enters a child by giving a fresh native callback that realm's
        // Function.prototype before invoking it.
        engine.define_global("installWasm", 0, |ctx, _, _| {
            lumen_web::install_wasm_in_realm(ctx)?;
            Ok(lumen_host::Value::Undefined)
        });
        let init = format!(
            r#"
            Reflect.setPrototypeOf(installWasm, {name}.global.Function.prototype);
            {name}.global.__wasm = 123;
            installWasm();
            {name}.evalScript(`var answer = {answer}; {setup}`);
            installWasm();
            {name}.evalScript(`
                original === WebAssembly && __wasm === 123 && typeof fetch === "undefined"
                && g._addr === 0 && instance.exports.f() === answer
            `)
        "#
        );
        assert_eq!(eval(&mut engine, &init), "true");
    }
    engine.ctx().collect_garbage_for_host();
    let check = r#"
        a.evalScript('g.value = 8');
        [
            a.global.WebAssembly !== b.global.WebAssembly,
            a.global.WebAssembly.Module !== WebAssembly.Module,
            instance.exports.f(), g.value,
            a.evalScript('instance.exports.f()'), a.evalScript('g.value'),
            b.evalScript('instance.exports.f()'), b.evalScript('g.value')
        ].join()
    "#;
    assert_eq!(eval(&mut engine, check), "true,true,42,42,7,8,9,9");
}

#[test]
fn current_context_needs_no_engine_extension_or_global_eval() {
    let mut engine = Engine::new();
    eval(
        &mut engine,
        "globalThis.eval = undefined; globalThis.__wasm = 17",
    );
    assert!(lumen_web::install_wasm_in_realm(engine.ctx()).is_ok());
    eval(
        &mut engine,
        r#"
        var ready = false;
        WebAssembly.instantiate(Uint8Array.of(0,97,115,109,1,0,0,0))
            .then(({instance}) => { ready = instance instanceof WebAssembly.Instance; });
    "#,
    );
    engine.run_microtasks();
    assert_eq!(eval(&mut engine, "ready && __wasm === 17"), "true");
}

#[test]
fn imports_can_call_through_a_live_table_and_recover_from_exceptions() {
    let mut engine = Engine::new();
    install(&mut engine, &[lumen_web::wasm_extension()]);
    let script = r#"
        // Export the imported env.f and a local function g that returns 42.
        const bytes = Uint8Array.of(
            0,97,115,109,1,0,0,0, 1,5,1,96,0,1,127,
            2,9,1,3,101,110,118,1,102,0,0, 3,2,1,0,
            7,9,2,1,102,0,0,1,103,0,1, 10,6,1,4,0,65,42,11
        );
        const table = new WebAssembly.Table({element:'anyfunc', initial:1});
        const sentinel = new Error('retry');
        const {f,g} = new WebAssembly.Instance(new WebAssembly.Module(bytes), {
            env: {f() {
                const fn = table.get(0);
                if (!fn) throw sentinel;
                return fn();
            }}
        }).exports;
        let caught = false;
        try { f(); } catch (e) { caught = e === sentinel; }
        table.set(0,g);
        caught && f() === 42 && g() === 42
    "#;
    assert_eq!(eval(&mut engine, script), "true");
}

// g writes 7 at zero, calls env.f, then returns the byte at zero.
const IMPORT_MEMORY_PROBE: &str = r#"
    const bytes = Uint8Array.of(
        0,97,115,109,1,0,0,0, 1,8,2,96,0,0,96,0,1,127,
        2,9,1,3,101,110,118,1,102,0,0, 3,2,1,1, 5,3,1,0,1,
        7,9,2,1,109,2,0,1,103,0,1,
        10,18,1,16,0, 65,0,65,7,58,0,0, 16,0, 65,0,45,0,0,11
    );
    const {m,g} = new WebAssembly.Instance(new WebAssembly.Module(bytes), {env:{f}}).exports;
    const buffer = m.buffer;
    const view = new Uint8Array(buffer);
"#;

#[test]
fn wasm_and_import_share_an_existing_memory_view() {
    let mut engine = Engine::new();
    install(&mut engine, &[lumen_web::wasm_extension()]);
    eval(
        &mut engine,
        "let seen; function f() { seen = view[0]; view[0] = 9; }",
    );
    eval(&mut engine, IMPORT_MEMORY_PROBE);
    assert_eq!(
        eval(
            &mut engine,
            "const result = g(); [seen, result, view[0]].join()"
        ),
        "7,9,9"
    );
    assert_eq!(eval(&mut engine, "buffer === m.buffer"), "true");
}

#[test]
fn nested_imports_and_throws_preserve_the_live_allocation() {
    let mut engine = Engine::new();
    install(&mut engine, &[lumen_web::wasm_extension()]);
    eval(
        &mut engine,
        r#"
        let nested = false;
        function f() {
            if (nested) { view[0] = 11; return; }
            nested = true;
            const value = g();
            new DataView(m.buffer).setUint8(0, value + 1);
            throw Error("stop");
        }
    "#,
    );
    eval(&mut engine, IMPORT_MEMORY_PROBE);
    engine.ctx().collect_garbage_for_host();
    assert_eq!(
        eval(
            &mut engine,
            r#"
        let message;
        try { g(); } catch (err) { message = err.message; }
        [message, view[0], g(), buffer === m.buffer].join()
    "#
        ),
        "stop,12,11,true"
    );
}

#[test]
fn wasm_memory_growth_replaces_only_on_success_and_prevents_transfer() {
    let mut engine = Engine::new();
    install(&mut engine, &[lumen_web::wasm_extension()]);
    let script = r#"
        const memory = new WebAssembly.Memory({initial:1, maximum:2});
        const original = memory.buffer;
        const view = new Uint8Array(original);
        view[0] = 37;
        let blocked = false;
        try { original.transfer(); } catch (err) { blocked = err instanceof TypeError; }
        memory.grow(0);
        const next = memory.buffer;
        memory.grow(1);
        const finalBuffer = memory.buffer;
        let failed = false;
        try { memory.grow(1); } catch (err) { failed = err instanceof RangeError; }
        blocked && failed && original.byteLength === 0 && view.length === 0 &&
            next.byteLength === 0 && memory.buffer === finalBuffer &&
            finalBuffer.byteLength === 131072 && new Uint8Array(finalBuffer)[0] === 37
    "#;
    assert_eq!(eval(&mut engine, script), "true");
}

#[test]
fn imported_memory_sees_data_segments_and_wasm_growth() {
    let mut engine = Engine::new();
    install(&mut engine, &[lumen_web::wasm_extension()]);
    let script = r#"
        const memory = new WebAssembly.Memory({initial:1});
        const first = new Uint8Array(memory.buffer);
        first[0] = 23;
        // Import env.m, initialize byte one, and export g() = memory.grow(1).
        const bytes = Uint8Array.of(
            0,97,115,109,1,0,0,0, 1,5,1,96,0,1,127,
            2,10,1,3,101,110,118,1,109,2,0,1, 3,2,1,0,
            7,5,1,1,103,0,0, 10,8,1,6,0,65,1,64,0,11,
            11,7,1,0,65,1,11,1,45
        );
        const {g} = new WebAssembly.Instance(new WebAssembly.Module(bytes), {env:{m:memory}}).exports;
        const before = first[1];
        const previous = g();
        const second = new Uint8Array(memory.buffer);
        [before, previous, first.length, second.length, second[0], second[1]].join()
    "#;
    assert_eq!(eval(&mut engine, script), "45,1,0,131072,23,45");
}

#[test]
fn shared_wasm_memory_uses_shared_array_buffer_and_shares_writes_and_growth() {
    let mut engine = Engine::new();
    install(&mut engine, &[lumen_web::wasm_extension()]);
    let script = r#"
        let missingInitialErr = false;
        try { new WebAssembly.Memory({maximum:2, shared:true}); }
        catch (err) { missingInitialErr = err instanceof TypeError; }

        let missingMaxErr = false;
        try { new WebAssembly.Memory({initial:1, shared:true}); }
        catch (err) { missingMaxErr = err instanceof TypeError; }

        let invalidRangeErr = false;
        try { new WebAssembly.Memory({initial:2, maximum:1, shared:true}); }
        catch (err) { invalidRangeErr = err instanceof RangeError; }

        let reads = 0;
        const memory = new WebAssembly.Memory({
            get initial() { return ++reads; },
            maximum: 2,
            shared: true,
        });
        const original = memory.buffer;
        const tag = Object.prototype.toString.call(original);
        const isSab = original instanceof SharedArrayBuffer;
        const oldView = new Uint8Array(original);
        oldView[0] = 37;

        // grow(0) refreshes the SharedArrayBuffer wrapper while aliasing the same bytes
        const prev0 = memory.grow(0);
        const afterZero = memory.buffer;
        const replacedAfterZero = afterZero !== original && afterZero instanceof SharedArrayBuffer;
        const zeroView = new Uint8Array(afterZero);
        zeroView[5] = 61;
        const aliasedAfterZero = oldView[5] === 61 && zeroView[0] === 37;

        // Import shared env.m (limits flag=3: min=1, max=2, shared=true),
        // initialize byte 1 to 45, export r(addr) -> i32.load8_u, w(addr, v) -> i32.store8, g() -> memory.grow(1).
        const bytes = Uint8Array.of(
            0,97,115,109,1,0,0,0,
            // type section: 0: (i32)->(i32), 1: (i32,i32)->(), 2: ()->(i32)
            1,15,3, 96,1,127,1,127, 96,2,127,127,0, 96,0,1,127,
            // import section: env.m memory limits(flag=3, min=1, max=2)
            2,11,1, 3,101,110,118, 1,109, 2, 3,1,2,
            // function section: f0:0, f1:1, f2:2
            3,4,3, 0,1,2,
            // export section: r->0, w->1, g->2
            7,13,3, 1,114,0,0, 1,119,0,1, 1,103,0,2,
            // code section
            10,26,3,
              7,0, 32,0, 45,0,0, 11,           // r: local.get 0; i32.load8_u 0 0
              9,0, 32,0, 32,1, 58,0,0, 11,     // w: local.get 0; local.get 1; i32.store8 0 0
              6,0, 65,1, 64,0, 11,             // g: i32.const 1; memory.grow 0
            // data section: active seg at offset 1 = [45]
            11,7,1, 0,65,1,11, 1,45
        );
        const mod = new WebAssembly.Module(bytes);
        let mismatchLinkErr = false;
        try {
            new WebAssembly.Instance(mod, {env:{m: new WebAssembly.Memory({initial:1, maximum:2})}});
        } catch (err) {
            mismatchLinkErr = err instanceof WebAssembly.LinkError;
        }

        const {r, w, g} = new WebAssembly.Instance(mod, {env:{m:memory}}).exports;
        const wasmSawJsWrite = r(0);
        const jsSawDataSeg = oldView[1];
        w(2, 99);
        const jsSawWasmWrite = oldView[2];

        const prevGrow = g();
        const grown = memory.buffer;
        const newView = new Uint8Array(grown);
        newView[3] = 77;
        oldView[4] = 88;
        let pastMaxErr = false;
        try { memory.grow(1); } catch (err) { pastMaxErr = err instanceof RangeError; }
        const failedGrowPreservesIdentity = memory.buffer === grown;

        // Binary validation & CompileError for invalid memory limits (declared & imported)
        // LEB128(65536) = [0x80, 0x80, 0x04]; LEB128(65537) = [0x81, 0x80, 0x04]
        const invalidModules = [
            // Declared shared memory min=2 > max=1
            Uint8Array.of(0,97,115,109,1,0,0,0, 5,4,1, 3,2,1),
            // Declared memory min=65537 (exceeds memory32 65536-page limit)
            Uint8Array.of(0,97,115,109,1,0,0,0, 5,5,1, 0, 0x81,0x80,0x04),
            // Declared shared memory max=65537
            Uint8Array.of(0,97,115,109,1,0,0,0, 5,6,1, 3, 1, 0x81,0x80,0x04),
            // Imported shared memory min=2 > max=1
            Uint8Array.of(0,97,115,109,1,0,0,0, 2,11,1, 3,101,110,118, 1,109, 2, 3,2,1),
            // Imported memory min=65537
            Uint8Array.of(0,97,115,109,1,0,0,0, 2,12,1, 3,101,110,118, 1,109, 2, 0, 0x81,0x80,0x04),
            // Imported shared memory max=65537
            Uint8Array.of(0,97,115,109,1,0,0,0, 2,13,1, 3,101,110,118, 1,109, 2, 3, 1, 0x81,0x80,0x04),
        ];
        let allInvalidRejected = true;
        for (const bad of invalidModules) {
            if (WebAssembly.validate(bad)) allInvalidRejected = false;
            try { new WebAssembly.Module(bad); allInvalidRejected = false; }
            catch (err) { if (!(err instanceof WebAssembly.CompileError)) allInvalidRejected = false; }
        }
        // Valid 65536-page boundary for declared & imported shared memory
        const validMaxDeclared = WebAssembly.validate(
            Uint8Array.of(0,97,115,109,1,0,0,0, 5,6,1, 3, 1, 0x80,0x80,0x04)
        );
        const validMaxImported = WebAssembly.validate(
            Uint8Array.of(0,97,115,109,1,0,0,0, 2,13,1, 3,101,110,118, 1,109, 2, 3, 1, 0x80,0x80,0x04)
        );

        [
            missingInitialErr,
            missingMaxErr,
            invalidRangeErr,
            reads,
            mismatchLinkErr,
            tag,
            isSab,
            prev0,
            replacedAfterZero,
            aliasedAfterZero,
            wasmSawJsWrite,
            jsSawDataSeg,
            jsSawWasmWrite,
            prevGrow,
            grown !== afterZero,
            grown instanceof SharedArrayBuffer,
            original.byteLength,
            oldView.length,
            grown.byteLength,
            newView.length,
            newView[0],
            oldView[3],
            newView[4],
            r(3),
            r(4),
            pastMaxErr,
            failedGrowPreservesIdentity,
            allInvalidRejected,
            validMaxDeclared,
            validMaxImported
        ].join(",")
    "#;
    assert_eq!(
        eval(&mut engine, script),
        "true,true,true,1,true,[object SharedArrayBuffer],true,1,true,true,37,45,99,1,true,true,65536,65536,131072,131072,37,77,88,77,88,true,true,true,true,true"
    );
}

#[test]
fn exported_externref_table_grows_and_preserves_values() {
    let mut engine = Engine::new();
    install(&mut engine, &[lumen_web::wasm_extension()]);
    let script = r#"
        // (module (table (export "t") 1 5 externref))
        const bytes = Uint8Array.of(0,97,115,109,1,0,0,0,
            4,5,1,111,1,1,5, 7,5,1,1,116,1,0);
        const {t} = new WebAssembly.Instance(new WebAssembly.Module(bytes)).exports;
        const original = t.get(0);
        const offset = t.grow(4);
        const empty = t.get(offset);
        t.set(0, undefined);
        [undefined,null,true,false].forEach((v,i) => t.set(offset+i,v));
        let failed = false;
        try { t.grow(1); } catch (e) { failed = e instanceof RangeError; }
        original === null && offset === 1 && empty === undefined && failed &&
            t.length === 5 && t.get(0) === undefined && t.get(1) === undefined &&
            t.get(2) === null && t.get(3) === true && t.get(4) === false
    "#;
    assert_eq!(eval(&mut engine, script), "true");
}

#[test]
fn standalone_tables_preserve_fill_identity_and_reject_invalid_growth() {
    let mut engine = Engine::new();
    install(&mut engine, &[lumen_web::wasm_extension()]);
    let script = r#"
        const token = {};
        const t = new WebAssembly.Table({element:'externref', initial:1});
        const f = new WebAssembly.Table({element:'anyfunc', initial:0, maximum:2});
        const old = t.grow(2, token);
        let errors = 0;
        try { f.grow(1, true); } catch (e) { if (e instanceof TypeError) errors++; }
        try { t.grow(-1); } catch (e) { if (e instanceof TypeError) errors++; }
        old === 1 && t.get(0) === undefined && t.get(1) === token &&
            t.get(2) === token && errors === 2 && f.grow(2) === 0 &&
            f.grow(0) === 2 && f.get(1) === null
    "#;
    assert_eq!(eval(&mut engine, script), "true");
}

#[test]
fn imported_table_shares_sparse_growth_and_overrides() {
    let mut engine = Engine::new();
    install(&mut engine, &[lumen_web::wasm_extension()]);
    let script = r#"
        const t = new WebAssembly.Table({element:'externref', initial:1});
        const mod = new WebAssembly.Module(Uint8Array.of(
            0,97,115,109,1,0,0,0, 2,11,1,3,101,110,118,1,116,1,111,0,1,
            7,5,1,1,116,1,0
        ));
        const other = new WebAssembly.Instance(mod, {env:{t}}).exports.t;
        const token = {};
        other.grow(1000000,token);
        t.set(1,false);
        t.grow(2);
        other.length === 1000003 && other.get(1) === false &&
            other.get(2) === token && t.get(1000000) === token &&
            other.get(1000001) === undefined
    "#;
    assert_eq!(eval(&mut engine, script), "true");
}

#[test]
fn externrefs_roundtrip_through_imports_and_nonzero_table() {
    let mut engine = Engine::new();
    install(&mut engine, &[lumen_web::wasm_extension()]);
    assert_eq!(
        eval(
            &mut engine,
            r#"
        // Table 0 is funcref. Table 1 is an exported externref table with limits 1..3.
        // roundtrip(x) sets slot 0 to echo(x), then reads it back.
        const bytes = Uint8Array.of(
            0,97,115,109,1,0,0,0,1,16,3,96,1,111,1,111,
            96,1,111,1,127,96,1,127,1,111,2,12,1,3,101,110,
            118,4,101,99,104,111,0,0,3,4,3,0,1,2,4,8,
            2,112,0,1,111,1,1,3,7,30,4,1,116,1,1,9,
            114,111,117,110,100,116,114,105,112,0,1,4,103,114,111,119,
            0,2,3,103,101,116,0,3,10,33,3,14,0,65,0,32,
            0,16,0,38,1,65,0,37,1,11,9,0,32,0,65,1,
            252,15,1,11,6,0,32,0,37,1,11
        );
        const {t, roundtrip, grow, get} = new WebAssembly.Instance(
            new WebAssembly.Module(bytes), {env:{echo: x => x}}
        ).exports;
        const obj = {};
        if (grow(obj) !== 1 || grow(undefined) !== 2 || grow(null) !== -1) throw Error("grow");
        for (let i = 0; i < 300; i++) {
            const x = {i};
            if (roundtrip(x) !== x || t.get(0) !== x) throw Error("identity");
        }
        t.set(0, false);
        get(0) === false && get(1) === obj && t.get(1) === obj &&
            get(2) === undefined && roundtrip(null) === null
    "#
        ),
        "true"
    );
}

#[test]
fn null_filled_table_growth_exposes_a_null_last_slot() {
    let mut engine = Engine::new();
    install(&mut engine, &[lumen_web::wasm_extension()]);
    assert_eq!(
        eval(
            &mut engine,
            r#"
        // ref.null extern; i32.const 1; table.grow 0; drop;
        // table.size 0; i32.const 1; i32.sub; table.get 0; ref.is_null
        const bytes = Uint8Array.of(
            0,97,115,109,1,0,0,0,1,5,1,96,0,1,127,3,
            2,1,0,4,5,1,111,1,0,2,7,5,1,1,110,0,
            0,10,21,1,19,0,208,111,65,1,252,15,0,26,252,16,
            0,65,1,107,37,0,209,11
        );
        const {n} = new WebAssembly.Instance(new WebAssembly.Module(bytes)).exports;
        n()
    "#
        ),
        "1"
    );
}
