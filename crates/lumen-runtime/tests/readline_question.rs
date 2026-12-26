use lumen_runtime::Runtime;

#[test]
fn readline_questions_use_the_matching_interface() {
    Runtime::new()
        .eval_module(
            r#"
            import readline from "node:readline";
            import { createInterface, Interface } from "node:readline/promises";
            import { Readable } from "node:stream";

            for (const make of [createInterface, opts => new Interface(opts), readline.promises.createInterface]) {
                let prompt = "";
                const rl = make({
                    input: Readable.from(["bob\n"]),
                    output: { write(s) { prompt += s; } }
                });
                if (!(rl instanceof Interface)) throw Error("wrong interface");
                const answer = await rl.question("name? ");
                if (answer !== "bob" || prompt !== "name? ") throw Error("promise question");
                rl.close();
            }
            const reader = readline.createInterface({ input: Readable.from(["amy\n"]) });
            const answer = await new Promise(resolve => reader.question("name? ", resolve));
            if (answer !== "amy") throw Error("callback question");
            reader.close();
            "#,
            "readline_question.mjs",
        )
        .unwrap();
}
