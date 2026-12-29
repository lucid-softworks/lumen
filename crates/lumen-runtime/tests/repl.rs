use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;

use lumen_runtime::{Completion, ConsoleOut, Runtime};

#[derive(Clone, Default)]
struct Captured(Rc<RefCell<Vec<u8>>>);
impl Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn repl_evaluates_streamed_commands_and_multiline_input() {
    let mut runtime = Runtime::new();
    let out = Captured::default();
    runtime.engine().ctx().op_state().put(ConsoleOut {
        out: Box::new(out.clone()),
        err: Box::new(Captured::default()),
    });
    let source = r#"
      const repl = require("node:repl"), { Readable } = require("node:stream");
      const input = new Readable(), chunks = [];
      const output = { write(value) { chunks.push(String(value)); return true; } };
      const server = repl.start({ prompt: "L> ", input, output, ignoreUndefined: true });
      server.defineCommand("echo", { help: "echo text", action(value) { this._write("echo:" + value + "\n"); this.displayPrompt(); } });
      server.on("close", () => {
        console.log("shape", server instanceof repl.REPLServer, server.getPrompt(), repl.writer(3));
        console.log("output", JSON.stringify(chunks.join("")));
      });
      input.push("1 + 2\n");
      input.push("({\n");
      input.push("answer: 42\n");
      input.push("})\n");
      input.push(".echo hello\n");
      input.push("undefined\n");
      input.push(".exit\n");
      input.push(null);
    "#;
    match runtime.eval(source).expect("source parses") {
        Completion::Value(_) => {}
        Completion::Throw { name, message } => panic!("uncaught {name}: {message}"),
    }
    assert_eq!(
        String::from_utf8(out.0.borrow().clone())
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "shape true L>  3",
            "output \"L> 3\\nL> ... ... { answer: 42 }\\nL> echo:hello\\nL> L> \"",
        ]
    );
}

#[test]
fn repl_server_supports_direct_calls_and_legacy_inheritance() {
    let mut runtime = Runtime::new();
    let source = r#"
      const { REPLServer } = require("node:repl");
      const { Interface } = require("node:readline");
      const { PassThrough } = require("node:stream");
      const { inherits } = require("node:util");
      function Legacy(options) { REPLServer.apply(this, arguments); }
      inherits(Legacy, REPLServer);
      for (const legacy of [false, true]) {
        const input = new PassThrough(), output = new PassThrough();
        const options = { input, output, prompt: "test> ", terminal: false };
        const server = legacy ? new Legacy(options) : REPLServer(options);
        if (!(server instanceof REPLServer) || !(server instanceof Interface) ||
            server.constructor !== (legacy ? Legacy : REPLServer) || server.getPrompt() !== "test> ")
          throw new Error("wrong REPL receiver");
        let receiver;
        server.defineCommand("probe", function () { receiver = this; });
        input.emit("data", ".probe\n");
        server.close();
        if (receiver !== server) throw new Error("command ran on another receiver");
      }
    "#;
    if let Completion::Throw { name, message } = runtime.eval(source).expect("source parses") {
        panic!("uncaught {name}: {message}");
    }
}

#[test]
fn repl_server_is_callable_without_new_and_via_util_inherits() {
    Runtime::new()
        .eval_module(
            r#"
            import assert from "node:assert/strict";
            import readline from "node:readline";
            import repl from "node:repl";
            import { PassThrough } from "node:stream";
            import util from "node:util";

            assert.equal(repl.REPLServer.name, "REPLServer");
            assert.equal(repl.REPLServer.prototype.constructor, repl.REPLServer);
            assert.equal(Object.getPrototypeOf(repl.REPLServer), readline.Interface);
            assert.equal(
              Object.getPrototypeOf(repl.REPLServer.prototype),
              readline.Interface.prototype,
            );

            function makePair() {
              const input = new PassThrough();
              const chunks = [];
              const output = new PassThrough();
              output.on("data", (chunk) => chunks.push(chunk.toString("utf8")));
              return { input, output, chunks };
            }

            // 1. Legacy util.inherits + apply() subclass
            function LegacyRepl(options) {
              repl.REPLServer.apply(this, [options]);
              this.legacyFlag = true;
            }
            util.inherits(LegacyRepl, repl.REPLServer);
            {
              const { input, output, chunks } = makePair();
              const srv = new LegacyRepl({ prompt: "L> ", input, output });
              assert.ok(srv instanceof LegacyRepl);
              assert.ok(srv instanceof repl.REPLServer);
              assert.ok(srv instanceof readline.Interface);
              assert.equal(srv.legacyFlag, true);
              assert.equal(srv.getPrompt(), "L> ");
              const closed = new Promise((resolve) => srv.once("close", resolve));
              input.end("2 + 3\n");
              await closed;
              assert.ok(chunks.join("").includes("5"));
            }

            // 2. Direct call without new
            {
              const { input, output, chunks } = makePair();
              const srv = repl.REPLServer({ prompt: "D> ", input, output });
              assert.ok(srv instanceof repl.REPLServer);
              assert.ok(srv instanceof readline.Interface);
              assert.equal(srv.getPrompt(), "D> ");
              const closed = new Promise((resolve) => srv.once("close", resolve));
              input.end("6 * 7\n");
              await closed;
              assert.ok(chunks.join("").includes("42"));
            }

            // 3. Foreign receiver returns a fresh REPLServer and leaves receiver untouched
            {
              const { input, output } = makePair();
              const foreign = { untouched: 1 };
              const srv = repl.REPLServer.call(foreign, { prompt: "F> ", input, output });
              assert.notEqual(srv, foreign);
              assert.ok(srv instanceof repl.REPLServer);
              assert.deepEqual(foreign, { untouched: 1 });
              srv.close();
            }

            // 4. ES6 class subclass and Reflect.construct
            class ModernRepl extends repl.REPLServer {
              constructor(options) {
                super(options);
                this.modernFlag = true;
              }
            }
            {
              const { input, output } = makePair();
              const srv = new ModernRepl({ prompt: "M> ", input, output });
              assert.ok(srv instanceof ModernRepl);
              assert.ok(srv instanceof repl.REPLServer);
              assert.ok(srv instanceof readline.Interface);
              assert.equal(srv.modernFlag, true);
              srv.close();
            }
            {
              const { input, output } = makePair();
              const srv = Reflect.construct(
                repl.REPLServer,
                [{ prompt: "R> ", input, output }],
                ModernRepl,
              );
              assert.equal(Object.getPrototypeOf(srv), ModernRepl.prototype);
              assert.ok(srv instanceof repl.REPLServer);
              srv.close();
            }
            "#,
            "repl_call_without_new.mjs",
        )
        .expect("REPLServer must support calls without new and util.inherits");
}
