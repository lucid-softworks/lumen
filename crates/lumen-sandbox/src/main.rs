//! Private worker executable. Only the supervisor supplies the wall deadline.
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[path = "linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;
#[cfg(all(windows, target_pointer_width = "64"))]
mod windows_worker;
#[cfg(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
mod wire;

#[cfg(not(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    target_os = "macos",
    all(windows, target_pointer_width = "64")
)))]
fn main() {
    eprintln!("unsupported lumen-sandbox platform");
    std::process::exit(1);
}

#[cfg(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    target_os = "macos",
    all(windows, target_pointer_width = "64")
))]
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
        #[cfg(windows)]
        windows_worker::verify()?;
        #[cfg(unix)]
        {
            let mut args = std::env::args().skip(1);
            let cpu: u32 = args.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            let bytes: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            platform::restrict(cpu, bytes)?;
        }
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
