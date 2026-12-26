use lumen_runtime::Runtime;

#[test]
fn readline_keeps_the_last_line_and_split_characters() {
    Runtime::new()
        .eval_module(
            include_str!("fixtures/readline_last_line.mjs"),
            "readline_last_line.mjs",
        )
        .unwrap();
}
