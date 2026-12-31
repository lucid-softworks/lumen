use lumen_runtime::Runtime;

#[test]
fn builtin_sync_refreshes_existing_bindings_without_changing_export_names() {
    Runtime::new()
        .eval_module(
            r#"
        import Module, {registerHooks, syncBuiltinESMExports} from "node:module";
        const named = await import("module");
        const original = registerHooks;
        Module.registerHooks = function replacement() {};
        Module.extra = 1;
        if (named.registerHooks !== original) throw Error("premature refresh");
        syncBuiltinESMExports();
        if (registerHooks !== Module.registerHooks || named.registerHooks !== registerHooks ||
            named.default !== Module || "extra" in named) throw Error("sync");
        delete Module.registerHooks;
        syncBuiltinESMExports();
        if (registerHooks !== undefined || !("registerHooks" in named)) throw Error("delete");
        Module.registerHooks = original;
        syncBuiltinESMExports();
        if (registerHooks !== original) throw Error("restore");
    "#,
            "builtin_sync.mjs",
        )
        .unwrap();
}

#[test]
fn first_esm_import_uses_initial_names_and_current_values() {
    let mut runtime = Runtime::new();
    runtime
        .eval_module(
            r#"
            const fs = require("fs");
            fs.extra = 1;
            delete fs.readFileSync;
            fs.writeFileSync = function replacement() {};
            "#,
            "mutate.mjs",
        )
        .unwrap();
    runtime
        .eval_module(
            r#"
            const named = await import("node:fs");
            if (!("readFileSync" in named) || named.readFileSync !== undefined ||
                "extra" in named || named.writeFileSync !== require("fs").writeFileSync)
                throw Error("initial builtin exports");
            "#,
            "consume.mjs",
        )
        .unwrap();
}

#[test]
fn builtins_share_names_and_identity_across_loaders() {
    Runtime::new()
        .eval_module(
            r#"
            import { isBuiltin, builtinModules } from "node:module";
            import { getDefaultSettings } from "node:http2";
            import { lookup } from "node:dns/promises";
            if (getDefaultSettings().initialWindowSize !== 65535) throw Error("http2 settings");
            if (lookup !== require("dns").promises.lookup) throw Error("promises first");
            for (const name of ["dns", "dns/promises", "vm", "wasi", "http2", "dgram", "child_process"]) {
                if (!isBuiltin(name) || !builtinModules.includes(name)) throw Error("missing " + name);
                const mod = process.getBuiltinModule("node:" + name);
                const ns = await import("node:" + name);
                if (ns.default !== mod || require(name) !== mod || require("node:" + name) !== mod)
                    throw Error("identity " + name);
                const keys = Object.keys(mod).sort().join(",");
                if (Object.keys(ns).filter(k => k !== "default").sort().join(",") !== keys)
                    throw Error("export names " + name);
                for (const key of Object.keys(mod)) {
                    if (ns[key] !== mod[key]) throw Error(name + "." + key);
                }
            }
            "#,
            "builtins.mjs",
        )
        .unwrap();
}

#[test]
fn builtin_modules_honor_allowlists_and_keep_dependencies_private() {
    Runtime::builder()
        .with_builtins(["dns/promises", "http2"])
        .build()
        .unwrap()
        .eval_module(
            r#"
            import { Resolver } from "node:dns/promises";
            import { connect } from "http2";
            if (typeof Resolver !== "function" || typeof connect !== "function") throw Error("missing");
            for (const name of ["dns", "stream", "dgram", "vm"]) {
                if (process.getBuiltinModule(name) !== undefined) throw Error("exposed " + name);
                let blocked = false;
                try { await import("node:" + name); } catch { blocked = true; }
                if (!blocked) throw Error("imported " + name);
                for (const spec of [name, "node:" + name]) {
                    let denied = false;
                    try { require(spec); } catch (e) { denied = e.code === "MODULE_NOT_FOUND"; }
                    if (!denied) throw Error("required " + spec);
                }
            }
            "#,
            "restricted.mjs",
        )
        .unwrap();
}

#[test]
fn builtin_require_observes_redirects_and_deregistration() {
    Runtime::new()
        .eval_module(
            r#"
            const Module = require("module");
            const dns = require("dns");
            const vm = require("node:vm");
            const hooks = Module.registerHooks({
                resolve(spec, context, next) {
                    if (spec === "dns") return {url: "node:vm", shortCircuit: true};
                    return next(spec, context);
                }
            });
            if (require("dns") !== vm) throw Error("ignored redirect");
            hooks.deregister();
            if (require("dns") !== dns) throw Error("stale redirect");
            const load = Module._load;
            try {
                Module._load = () => vm;
                if (require("node:dns") !== vm) throw Error("ignored _load");
            } finally {
                Module._load = load;
            }
            "#,
            "redirect.mjs",
        )
        .unwrap();
}

#[test]
fn builtin_imports_use_bootstrap_intrinsics() {
    Runtime::new()
        .eval_module(
            r#"
            const saved = Number.isInteger;
            const savedEval = globalThis.eval;
            const savedWeakMap = globalThis.WeakMap;
            const fail = () => { throw Error("initializer called user code"); };
            try {
                Number.isInteger = fail;
                globalThis.eval = fail;
                globalThis.WeakMap = fail;
                const dns = process.getBuiltinModule("dns");
                const vm = process.getBuiltinModule("vm");
                if (typeof dns.resolve !== "function" || vm.runInThisContext("2 + 2") !== 4)
                    throw Error("invalid builtin");
            } finally {
                Number.isInteger = saved;
                globalThis.eval = savedEval;
                globalThis.WeakMap = savedWeakMap;
            }
            "#,
            "intrinsics.mjs",
        )
        .unwrap();
}
