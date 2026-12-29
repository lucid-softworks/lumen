//! Private worker executable. Only the supervisor supplies the wall deadline.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod linux;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod wire;

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn main() {
    eprintln!("lumen-sandbox requires Linux x86-64");
    std::process::exit(1);
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn main() {
    use lumen::embed::{Ctx, Value};
    use lumen::{Completion, Engine};
    use std::io::{self, Write};

    fn call(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
        let [Value::Str(name), Value::Str(arg)] = args else {
            return Err(ctx.make_error("TypeError", "hostCall requires two strings"));
        };
        let reply = (|| -> io::Result<_> {
            let mut out = io::stdout().lock();
            out.write_all(&[wire::CALL])?;
            wire::send(&mut out, name)?;
            wire::send(&mut out, arg)?;
            let mut input = io::stdin().lock();
            Ok((wire::tag(&mut input)?, wire::receive(&mut input)?))
        })();
        match reply {
            Ok((wire::VALUE, text)) => Ok(Value::from_string(text)),
            Ok((wire::ERROR, text)) => Err(ctx.make_error("Error", text)),
            // A partial frame cannot be recovered from.
            _ => std::process::exit(1),
        }
    }

    fn run() -> io::Result<()> {
        let mut args = std::env::args().skip(1);
        let cpu: u32 = args.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        let bytes: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        linux::restrict(cpu, bytes)?;
        let source = wire::receive(&mut io::stdin().lock())?;
        let mut engine = Engine::new();
        engine.set_tier(lumen::bytecode::Tier::Interp);
        engine.define_global("hostCall", 2, call);
        let (tag, text) = match engine.eval(&source, false) {
            Ok(Completion::Value(value)) => (wire::VALUE, value),
            Ok(Completion::Throw { name, message }) => (wire::ERROR, format!("{name}: {message}")),
            Err(err) => (
                wire::ERROR,
                format!("SyntaxError: {} (line {})", err.message, err.line),
            ),
        };
        let mut out = io::stdout().lock();
        out.write_all(&[tag])?;
        wire::send(&mut out, &text)
    }

    std::process::exit(i32::from(run().is_err()));
}
