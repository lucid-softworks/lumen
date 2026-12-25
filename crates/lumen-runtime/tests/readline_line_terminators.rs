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
fn readline_splits_all_supported_line_terminators() {
    let mut runtime = Runtime::new();
    let out = Captured::default();
    runtime.engine().ctx().op_state().put(ConsoleOut {
        out: Box::new(out.clone()),
        err: Box::new(Captured::default()),
    });
    let source = r#"
        const { createInterface } = require('node:readline');
        const { Readable } = require('node:stream');
        async function collect(chunks) {
            const input = new Readable({ read() {} });
            const lines = [];
            const done = (async () => {
                for await (const line of createInterface({ input })) lines.push(line);
            })();
            for (const chunk of chunks) input.push(chunk);
            input.push(null);
            await done;
            return lines;
        }
        (async () => {
            for (const text of ['a\rb\n', 'a\u2028b\n', 'a\u2029b\n', 'a\r\nb\n']) {
                console.log((await collect([text])).join('|'));
            }
            console.log((await collect(['a\r', '\nb\n'])).join('|'));
            console.log((await collect(['a\r'])).join('|'));
            const separator = Buffer.from('a\u2028b\n');
            console.log((await collect([separator.subarray(0, 2), separator.subarray(2)])).join('|'));
        })();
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
        ["a|b", "a|b", "a|b", "a|b", "a|b", "a", "a|b"]
    );
}
