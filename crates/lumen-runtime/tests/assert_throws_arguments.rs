use lumen_runtime::Runtime;

// The same script passes in Node.js 26.15.1.
#[test]
fn assert_throws_arguments() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert";
            const caught = (fn) => { try { fn(); } catch (e) { return e; } throw Error(`expected a throw: ${fn}`); };
            const check = (error, code, text) => {
                if (error?.code !== code || !error.message.includes(text)) throw Error(`${error?.code} ${error?.message}`);
            };
            const raise = (value) => () => { throw value; };
            const a = new Error("a");

            // Calling something that isn't a function must not count as the expected exception.
            for (const method of ["throws", "doesNotThrow"]) {
                check(caught(() => assert[method]()), "ERR_INVALID_ARG_TYPE", 'The "fn" argument must be of type function. Received undefined');
                check(caught(() => assert[method]("x")), "ERR_INVALID_ARG_TYPE", "Received type string ('x')");
            }

            const throws = (...args) => caught(() => assert.throws(...args));
            const rejects = (fn, ...args) => assert.rejects(async () => fn(), ...args).then(() => undefined, (e) => e);
            for (const run of [throws, rejects]) {
                check(await run(raise(a), 5), "ERR_INVALID_ARG_TYPE", 'The "error" argument must be of type function or an instance of Error, RegExp, or Object. Received type number (5)');
                check(await run(raise(a), "a", "message"), "ERR_INVALID_ARG_TYPE", "Received type string ('a')");
                check(await run(raise(a), {}), "ERR_INVALID_ARG_VALUE", "The argument 'error' may not be an empty object. Received {}");
                check(await run(raise(a), []), "ERR_INVALID_ARG_VALUE", "Received []");
                check(await run(raise(a), "a"), "ERR_AMBIGUOUS_ARGUMENT", 'The error message "a" is identical to the message.');
                check(await run(raise("a"), "a"), "ERR_AMBIGUOUS_ARGUMENT", 'The error "a" is identical to the message.');
                // Without an exception the assertion fails before the error is compared.
                check(await run(() => {}, {}), "ERR_ASSERTION", "Missing expected");
            }

            // The function runs before the expected error is checked, also when it doesn't throw.
            for (const args of [[5], ["a", "message"]]) {
                for (const run of [throws, rejects]) {
                    for (const end of [raise(a), () => {}]) {
                        let calls = 0;
                        check(await run(() => { calls++; end(); }, ...args), "ERR_INVALID_ARG_TYPE", 'The "error" argument');
                        if (calls !== 1) throw Error(`the function ran ${calls} times`);
                    }
                }
            }
            // An invalid expected error must not leave the promise unhandled.
            let unhandled = 0;
            const count = () => { unhandled++; };
            process.on("unhandledRejection", count);
            check(await assert.rejects(Promise.reject(a), 5).catch((e) => e), "ERR_INVALID_ARG_TYPE", "Received type number (5)");
            await new Promise((resolve) => setTimeout(resolve, 10));
            process.off("unhandledRejection", count);
            if (unhandled !== 0) throw Error("the rejection was not handled");

            for (const args of [[], [undefined], [null], ["b"], [Error], [/a/], [{ message: "a" }], [new Error("a")], [() => true], [Error, "message"]]) {
                assert.throws(raise(a), ...args);
                await assert.rejects(Promise.reject(a), ...args);
            }
            assert.doesNotThrow(() => {}, {});
            "#,
            "assert_throws_arguments.mjs",
        )
        .unwrap();
}
