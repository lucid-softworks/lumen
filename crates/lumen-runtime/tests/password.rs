//! End-to-end coverage for Bun.password over the native Argon2/bcrypt worker ops.

use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;

use lumen_runtime::{Completion, ConsoleOut, Runtime};

#[derive(Clone, Default)]
struct Captured(Rc<RefCell<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Captured {
    fn lines(&self) -> Vec<String> {
        String::from_utf8(self.0.borrow().clone())
            .expect("utf8 console output")
            .lines()
            .map(str::to_string)
            .collect()
    }
}

#[test]
fn bun_password_sync_and_async() {
    let mut rt = Runtime::new();
    let out = Captured::default();
    rt.engine().ctx().op_state().put(ConsoleOut {
        out: Box::new(out.clone()),
        err: Box::new(Captured::default()),
    });

    let source = r#"
      (async () => {
        const Bun = require("bun");
        const fixture = "$argon2id$v=19$m=64,t=1,p=1$Qlq4y6N6W71yfwUALUE1saUFYrEf6EgHwYFtX0swMtU$3Zy/fZUAYcYmCSCCix/WJ0szZpIJI6SYjmGVcdfGtPw";
        console.log("fixture", Bun.password.verifySync("hunter2", fixture), Bun.password.verifySync("wrong", fixture));

        const bcrypt = Bun.password.hashSync("secret", { algorithm: "bcrypt", cost: 4 });
        console.log("bcrypt", bcrypt.startsWith("$2b$04$"), Bun.password.verifySync("secret", bcrypt));
        for (const prefix of ["$2a$", "$2x$", "$2y$"]) {
          const alias = prefix + bcrypt.slice(4);
          if (!Bun.password.verifySync("secret", alias, "bcrypt") ||
              !await Bun.password.verify("secret", alias, "bcrypt")) {
            console.log("failed bcrypt alias", prefix);
          }
        }

        const argon = await Bun.password.hash("secret", { algorithm: "argon2id", memoryCost: 32, timeCost: 1 });
        console.log("argon", argon.startsWith("$argon2id$v=19$m=32,t=1,p=1$"), await Bun.password.verify("secret", argon));
        const algorithms = ["argon2id", "argon2i", "argon2d", "bcrypt"];
        for (const algorithm of algorithms) {
          const hash = algorithm === "bcrypt" ? bcrypt : Bun.password.hashSync("secret", {
            algorithm, memoryCost: 32, timeCost: 1,
          });
          console.log(algorithm,
            Bun.password.verifySync("secret", hash, algorithm),
            await Bun.password.verify("secret", hash, algorithm),
            Bun.password.verifySync("wrong", hash, algorithm),
            await Bun.password.verify("wrong", hash, algorithm));

          for (const other of [...algorithms, "unknown"]) {
            if (other === algorithm) continue;
            try {
              Bun.password.verifySync("secret", hash, other);
              console.log("missing throw", algorithm, other);
            } catch (error) {
              if (!(error instanceof TypeError)) throw error;
            }
            await Bun.password.verify("secret", hash, other).then(
              () => console.log("missing rejection", algorithm, other),
              error => { if (!(error instanceof TypeError)) throw error; },
            );
          }
        }
        console.log("shape", typeof Bun.password.hash, typeof Bun.password.verifySync, typeof Bun.password.needsRehash);
      })();
    "#;

    match rt.eval(source).expect("password script parses") {
        Completion::Value(_) => {}
        Completion::Throw { name, message } => panic!("uncaught {name}: {message}"),
    }

    assert_eq!(
        out.lines(),
        [
            "fixture true false",
            "bcrypt true true",
            "argon true true",
            "argon2id true true false false",
            "argon2i true true false false",
            "argon2d true true false false",
            "bcrypt true true false false",
            "shape function function undefined",
        ]
    );
}
