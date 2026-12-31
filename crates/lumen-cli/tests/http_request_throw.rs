use std::process::Command;

#[test]
fn request_listener_throw_reaches_uncaught_exception() {
    for handled in [false, true] {
        let script = r#"
            const http = require("node:http");
            const sentinel = Error("request sentinel");
            const server = http.createServer((req, res) => {
                if (handled) res.end("ok");
                throw sentinel;
            });
            if (handled) process.on("uncaughtException", (error, origin) => {
                console.log(error === sentinel, origin);
                server.close();
            });
            server.listen(0, "127.0.0.1", () => {
                http.get({host:"127.0.0.1", port:server.address().port}, res => res.resume())
                    .on("error", () => {});
                setTimeout(() => { console.log("later"); server.close(); }, 400);
            });
        "#;
        let output = Command::new(env!("CARGO_BIN_EXE_lumen-cli"))
            .args(["-e", &format!("const handled = {handled}; {script}")])
            .output()
            .unwrap();
        if handled {
            assert!(output.status.success(), "{output:?}");
            assert_eq!(output.stdout, b"true uncaughtException\nlater\n");
        } else {
            assert_eq!(output.status.code(), Some(1), "{output:?}");
            assert!(String::from_utf8_lossy(&output.stderr).contains("request sentinel"));
            assert!(output.stdout.is_empty(), "{output:?}");
        }
    }
}
