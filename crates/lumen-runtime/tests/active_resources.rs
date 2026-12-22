use lumen_runtime::Runtime;

#[test]
fn active_resources() {
    Runtime::new()
        .eval_module(
            r#"
            import fs from "node:fs/promises";
            const count = name => process.getActiveResourcesInfo().filter(n => n === name).length;
            const timer = setTimeout(() => {}, 5000);
            const interval = setInterval(() => {}, 5000);
            const immediate = setImmediate(() => {});
            try {
                if (count("Timeout") !== 2 || count("Immediate") !== 1) throw Error("timers");
                interval.unref();
                if (count("Timeout") !== 1) throw Error("unref");
                const first = fs.readFile("Cargo.toml");
                const failed = fs.readFile("missing-active-resource.fixture").catch(() => null);
                if (count("FSReqPromise") !== 2) throw Error("pending reads");
                await Promise.all([first, failed]);
                if (count("FSReqPromise")) throw Error("settled reads");
            } finally {
                clearTimeout(timer);
                clearInterval(interval);
                clearImmediate(immediate);
            }
            if (count("Timeout") || count("Immediate")) throw Error("stale timer");
            "#,
            "active_resources.mjs",
        )
        .unwrap();
}
