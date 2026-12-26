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
