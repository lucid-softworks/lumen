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
