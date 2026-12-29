use lumen_runtime::Runtime;

// Each fixture also runs under Node 26.8.1: `cat prelude.mjs <name>.mjs | node --input-type=module`.
// Except the converted-once cases in interim.mjs and trailers.mjs: Node converts those values twice.
fn run(name: &str, fixture: &str) {
    let source = format!(
        "{}\n{fixture}",
        include_str!("fixtures/http_response_informational/prelude.mjs")
    );
    Runtime::new()
        .eval_module(&source, name)
        .unwrap_or_else(|error| panic!("{name}: {error:?}"));
}

#[test]
fn informational_responses_reach_an_assigned_socket() {
    run(
        "interim.mjs",
        include_str!("fixtures/http_response_informational/interim.mjs"),
    );
}

#[test]
fn set_timeout_applies_to_the_socket() {
    run(
        "timeout.mjs",
        include_str!("fixtures/http_response_informational/timeout.mjs"),
    );
}

#[test]
fn add_trailers_validates_like_node() {
    run(
        "trailers.mjs",
        include_str!("fixtures/http_response_informational/trailers.mjs"),
    );
}

#[test]
fn served_responses_accept_the_methods() {
    run(
        "served.mjs",
        include_str!("fixtures/http_response_informational/served.mjs"),
    );
}
