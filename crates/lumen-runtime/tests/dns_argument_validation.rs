use lumen_runtime::Runtime;

#[test]
fn dns_validates_hostnames_and_callbacks() {
    Runtime::new()
        .eval_module(
            r#"
            import dns from "node:dns";
            function expectThrow(fn, code, label) {
                try { fn(); } catch (error) {
                    if (error instanceof TypeError && error.code === code) return;
                    throw error;
                }
                throw Error(`${label} did not throw`);
            }
            const unexpected = () => { throw Error("callback ran"); };

            for (const host of ["", null, undefined]) {
                expectThrow(() => dns.lookup(host, unexpected), "ERR_INVALID_ARG_VALUE", `lookup ${host}`);
                expectThrow(() => dns.lookup(host, {}, unexpected), "ERR_INVALID_ARG_VALUE", `lookup ${host}`);
                const error = await dns.promises.lookup(host).then(() => null, (e) => e);
                if (error?.code !== "ERR_INVALID_ARG_VALUE") throw Error(`promises.lookup ${host}: ${error}`);
            }
            expectThrow(() => dns.lookup("localhost"), "ERR_INVALID_ARG_TYPE", "lookup callback");

            const resolver = new dns.Resolver();
            for (const target of [dns, resolver]) {
                for (const method of ["resolve4", "resolveCname", "resolveSrv"]) {
                    expectThrow(() => target[method]("localhost"), "ERR_INVALID_ARG_TYPE", method);
                    // The third argument is the callback, even when the second is a function.
                    expectThrow(() => target[method]("localhost", unexpected, "ignored"), "ERR_INVALID_ARG_TYPE", method);
                }
                expectThrow(() => target.resolve("localhost", "A"), "ERR_INVALID_ARG_TYPE", "resolve");
                expectThrow(() => target.reverse("127.0.0.1"), "ERR_INVALID_ARG_TYPE", "reverse");
            }

            // Both callback positions still work. SRV has no backing query and always fails.
            const code = (...args) =>
                new Promise((done) => dns.resolveSrv("localhost", ...args, (error) => done(error.code)));
            if (await code() !== "ENOTIMP" || await code({}) !== "ENOTIMP") throw Error("callback position");
            const { address } = await dns.promises.lookup("localhost");
            if (!address) throw Error("lookup failed");
            "#,
            "dns_argument_validation.mjs",
        )
        .unwrap();
}
