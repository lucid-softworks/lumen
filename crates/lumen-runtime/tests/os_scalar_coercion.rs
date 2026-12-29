use lumen_runtime::Runtime;

#[test]
fn os_scalar_coercion() {
    let source = r#"
        import os from "node:os";
        for (const name of ["arch", "endianness", "homedir", "hostname", "machine",
                            "platform", "release", "tmpdir", "type", "version"]) {
            const getter = os[name];
            if (String(getter) !== getter()) throw Error(name + " string conversion");
        }
        for (const name of ["availableParallelism", "totalmem", "freemem", "uptime"]) {
            const getter = os[name];
            const value = getter + 0;
            if (!Number.isFinite(value) || value < 0) throw Error(name + " numeric conversion");
        }
        if (+os.availableParallelism !== os.availableParallelism()) throw Error("parallelism");
        for (const getter of [os.cpus, os.loadavg, os.userInfo]) {
            if (getter[Symbol.toPrimitive] !== undefined) throw Error("unexpected conversion hook");
        }
    "#;
    Runtime::new()
        .eval_module(source, "os_scalar_coercion.mjs")
        .unwrap();
}
