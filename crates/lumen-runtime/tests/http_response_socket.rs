//! `http.ServerResponse#assignSocket` and `#detachSocket`. Each fixture is one module behind a
//! shared prelude; the expected bytes and events were checked against Node 26.8.1.

use lumen_runtime::Runtime;

fn run(source: &str, key: &str) {
    Runtime::new().eval_module(source, key).unwrap();
}

macro_rules! fixture {
    ($name:ident) => {
        #[test]
        fn $name() {
            run(
                concat!(
                    include_str!("fixtures/http_response_socket/prelude.mjs"),
                    include_str!(concat!(
                        "fixtures/http_response_socket/",
                        stringify!($name),
                        ".mjs"
                    )),
                ),
                concat!(stringify!($name), ".mjs"),
            );
        }
    };
}

fixture!(assign);
fixture!(framing);
fixture!(headers);
fixture!(detach);
fixture!(collected);
fixture!(handoff);

// Node 26.8.1 writes the last chunk after the terminating one here.
#[test]
fn corked_before_assign_socket() {
    run(
        concat!(
            include_str!("fixtures/http_response_socket/prelude.mjs"),
            r#"
            const res = response(), socket = sink();
            res.cork();
            res.write("a");
            res.assignSocket(socket);
            res.end("b");
            socket.end();
            await settle();
            assert.equal(
                wire(socket),
                head("200 OK", DATE, KEEP, CHUNKED) + "1\r\na\r\n1\r\nb\r\n0\r\n\r\n",
            );
            "#,
        ),
        "corked_before_assign_socket.mjs",
    );
}

// Node writes the mutated value out; lumen rejects it before it reaches the socket.
#[test]
fn header_array_mutated_after_validation() {
    run(
        concat!(
            include_str!("fixtures/http_response_socket/prelude.mjs"),
            r#"
            const { res, socket } = assigned();
            const cookies = ["a=1"];
            res.setHeader("set-cookie", cookies);
            cookies.push("b=2\r\nX-Injected: 1");
            assert.throws(() => res.end(), { code: "ERR_INVALID_CHAR" });
            await settle();
            assert.equal(socket.text, "");
            "#,
        ),
        "header_array_mutated_after_validation.mjs",
    );
}
