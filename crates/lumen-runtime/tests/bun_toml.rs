use lumen_runtime::Runtime;

#[test]
fn arrays_require_a_closing_bracket() {
    Runtime::new()
        .eval_module(
            r#"
            for (const text of [
                "active = true\nports = [80, 443\nmode = 'local'\n",
                "ports = [",
                "ports = [80,",
                "ports = [[80]",
                "ports = ['not a delimiter: ]'",
            ]) {
                let error;
                try { Bun.TOML.parse(text); } catch (e) { error = e; }
                if (!(error instanceof SyntaxError)) throw Error("expected SyntaxError: " + text);
            }

            for (const text of [
                "ports = [80, 443]\nmode = 'local'",
                "ports = [\n 80, # first\n 443,\n]\nmode = 'local'",
            ]) {
                const value = Bun.TOML.parse(text);
                if (JSON.stringify(value.ports) !== "[80,443]" || value.mode !== "local")
                    throw Error("closed array changed: " + text);
            }

            const nested = Bun.TOML.parse('v = [[], ["]"], []]');
            if (JSON.stringify(nested.v) !== '[[],["]"],[]]') throw Error("wrong nested result");
            "#,
            "bun-toml-arrays.mjs",
        )
        .unwrap();
}
