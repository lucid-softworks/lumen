use lumen_runtime::Runtime;

#[test]
fn parse_args_short_groups() {
    Runtime::new()
        .eval_module(
            r#"
            import {parseArgs} from "node:util";
            const options = {a:{type:"boolean"}, b:{type:"boolean"}, file:{type:"string",short:"f"}};
            const parse = args => parseArgs({args, options, allowPositionals:true, tokens:true});
            const simple = parse(["-ab","pos"]);
            if (simple.tokens.map(t => t.index).join() !== "0,0,1") throw Error("indices");
            const group = parse(["-afname-with-dash","-bf","path","--","-ab"]);
            if (group.tokens.map(t => t.index).join() !== "0,0,1,1,3,4"
                || group.tokens[1].value !== "name-with-dash" || group.values.file !== "path"
                || group.positionals[0] !== "-ab") throw Error("grouped values");
            let code;
            try { parse(["-a-b","pos"]); } catch (e) { code = e.code; }
            if (code !== "ERR_PARSE_ARGS_UNKNOWN_OPTION") throw Error("embedded hyphen");
            "#,
            "parse_args_short_groups.mjs",
        )
        .unwrap();
}
