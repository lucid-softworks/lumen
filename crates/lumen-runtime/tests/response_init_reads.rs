use lumen_runtime::{Completion, Runtime};

#[test]
fn response_init_members_are_read_once_in_order() {
    let result = Runtime::new()
        .eval(
            r#"
            for (const create of [(init) => new Response(null, init), (init) => Response.json(1, init)]) {
                const log = [];
                const response = create({
                    get statusText() { log.push("statusText"); return "Created"; },
                    get status() {
                        log.push("status");
                        return { valueOf() { log.push("status value"); return 201; } };
                    },
                    get headers() { log.push("headers"); return { "x-test": "1" }; },
                });
                if (log.join() !== "headers,status,status value,statusText") throw Error(log.join());
                if (response.status !== 201 || response.statusText !== "Created") throw Error("status");
                if (response.headers.get("x-test") !== "1") throw Error("headers");

                // The headers are converted before `status` is read, so its getter cannot change them.
                for (const headers of [{ x: "before" }, [["x", "before"]]]) {
                    const kept = create({
                        headers,
                        get status() {
                            if (Array.isArray(headers)) headers[0][1] = "after";
                            else headers.x = "after";
                            return 200;
                        },
                    });
                    if (kept.headers.get("x") !== "before") throw Error("headers changed by status");
                }

                // Each item of a pair is converted before the next one is read.
                let name = "before";
                const pair = [{ toString() { return name; } }];
                Object.defineProperty(pair, 1, { get() { name = "after"; return "v"; } });
                if (create({ headers: [pair] }).headers.get("before") !== "v") throw Error("name changed by value");
            }

            const response = new Response(null, { status: undefined, statusText: undefined });
            if (response.status !== 200 || response.statusText !== "") throw Error("defaults");
            "#,
        )
        .unwrap();
    if let Completion::Throw { name, message } = result {
        panic!("{name}: {message}");
    }
}
