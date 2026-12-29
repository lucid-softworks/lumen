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
    use lumen::embed::{string_from_utf16, string_utf16_units, Ctx, Value};
    use lumen::{Completion, Engine};
    use std::io::{self, Write};

    fn to_wire(text: &str) -> Result<std::borrow::Cow<'_, str>, std::string::FromUtf16Error> {
        if text.is_ascii() {
            Ok(text.into())
        } else {
            String::from_utf16(&string_utf16_units(text)).map(Into::into)
        }
    }

    fn call(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
        let [Value::Str(name), Value::Str(arg)] = args else {
            return Err(ctx.make_error("TypeError", "hostCall requires two strings"));
        };
        // Validate both fields before starting a frame. Stored JS strings encode
        // lone surrogates using scalars that are valid host capability names.
        let malformed = |_| ctx.make_error("TypeError", "hostCall requires well-formed Unicode");
        let name = to_wire(name).map_err(malformed)?;
        let arg = to_wire(arg).map_err(malformed)?;
        let reply = (|| -> io::Result<_> {
            let mut out = io::stdout().lock();
            out.write_all(&[wire::CALL])?;
            wire::send(&mut out, &name)?;
            wire::send(&mut out, &arg)?;
            let mut input = io::stdin().lock();
            let tag = wire::tag(&mut input)?;
            let text = wire::receive(&mut input)?;
            Ok((
                tag,
                string_from_utf16(&text.encode_utf16().collect::<Vec<_>>()),
            ))
        })();
        match reply {
            Ok((wire::VALUE, text)) => Ok(Value::from_string(text)),
            Ok((wire::ERROR, text)) => Err(ctx.make_error("Error", text)),
            // A partial frame cannot be recovered from.
            _ => std::process::exit(1),
        }
    }

    fn initialize() -> io::Result<Engine> {
        let mut engine = Engine::new();
        engine.configure_sandbox_worker();
        if !matches!(engine.eval("delete globalThis.$262 && delete globalThis.ShadowRealm", false), Ok(Completion::Value(s)) if s == "true")
        {
            return Err(io::Error::other(
                "could not remove unrestricted realm access",
            ));
        }
        engine.define_global("hostCall", 2, call);
        Ok(engine)
    }

    fn run() -> io::Result<()> {
        #[cfg(windows)]
        windows_worker::verify()?;
        #[cfg(unix)]
        let (cpu, bytes) = {
            let mut args = std::env::args().skip(1);
            let cpu = args.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            let bytes = args.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            (cpu, bytes)
        };
        #[cfg(target_os = "linux")]
        platform::restrict(cpu, bytes)?;
        #[cfg(target_os = "macos")]
        let mut engine = platform::restrict(cpu, bytes, initialize)?;
        #[cfg(not(target_os = "macos"))]
        let mut engine = initialize()?;
        let source = wire::receive(&mut io::stdin().lock())?;
        let (tag, text) = match engine.eval(&source, false) {
            Ok(Completion::Value(value)) => (wire::VALUE, value),
            Ok(Completion::Throw { name, message }) => (wire::ERROR, format!("{name}: {message}")),
            Err(err) => (
                wire::ERROR,
                format!("SyntaxError: {} (line {})", err.message, err.line),
            ),
        };
        let mut out = io::stdout().lock();
        match to_wire(&text) {
            Ok(text) => {
                out.write_all(&[tag])?;
                wire::send(&mut out, &text)
            }
            Err(_) => {
                out.write_all(&[wire::ERROR])?;
                wire::send(&mut out, "TypeError: ill-formed Unicode in script result")
            }
        }
    }

    let result = run();
    #[cfg(target_os = "macos")]
    if let Err(error) = &result {
        eprintln!("sandbox worker failed: {error}");
    }
    std::process::exit(i32::from(result.is_err()));
}
