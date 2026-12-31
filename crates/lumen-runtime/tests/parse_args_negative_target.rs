use lumen_runtime::Runtime;

#[test]
fn parse_args_negative_target() {
    Runtime::new()
        .eval_module(
            r#"
            import {parseArgs} from "node:util";
            const options = {logfile:{type:"string"}, "no-logfile":{type:"boolean",short:"L"}};
            for (const flag of ["--no-logfile", "-L"]) {
                let error;
                try {
                    parseArgs({args:["--logfile","out.log",flag],options,allowNegative:true});
                } catch (e) { error = e; }
                if (error?.code !== "ERR_PARSE_ARGS_INVALID_OPTION_VALUE") throw Error(flag);
            }
            const explicit = parseArgs({args:["--logfile","out.log","-L"], options});
            if (explicit.values.logfile !== "out.log" || !explicit.values["no-logfile"])
                throw Error("explicit flag");
            options.logfile.type = "boolean";
            const negated = parseArgs({args:["--logfile","-L"],options,allowNegative:true});
            if (negated.values.logfile !== false) throw Error("boolean negation");
            "#,
            "parse_args_negative_target.mjs",
        )
        .unwrap();
}
