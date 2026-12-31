//! Bounded reads for BunFile streams and file-to-file Bun.write.
use super::{dispatch, fs_error, read_error, Ctx, Value};
use std::cell::RefCell;
use std::fs::File;
use std::io::{self, Read};
use std::rc::Rc;

// Keep the open descriptor in the stream's native function. Dropping an
// abandoned stream also drops the file, without a permanent resource id.
pub(super) fn reader(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let path = super::arg_path(ctx, args)?;
    let size = args
        .get(1)
        .and_then(Value::as_num_opt)
        .filter(|n| n.is_finite() && *n >= 1.0)
        .map_or(256 * 1024, |n| (n as usize).min(1024 * 1024));
    let state = RefCell::new(Some(None));
    Ok(ctx.new_native_fn(
        "readChunk",
        0,
        Rc::new(move |ctx, _, args| {
            let Some(open) = state.take() else {
                return Ok(Value::Null);
            };
            if matches!(args.first(), Some(Value::Bool(true))) {
                return Ok(Value::Null);
            }
            let (mut file, regular) = match open {
                Some(pair) => pair,
                None => {
                    let file = File::open(&path).map_err(|e| read_error(ctx, &path, e))?;
                    let regular = file.metadata().is_ok_and(|m| m.is_file());
                    (file, regular)
                }
            };
            // File::read_buf can fill spare capacity without clearing a
            // large buffer first. Bound this to one chunk. Pipes and
            // devices must yield after a short read instead of waiting.
            if regular {
                let mut bytes = Vec::with_capacity(size);
                (&mut file)
                    .take(size as u64)
                    .read_to_end(&mut bytes)
                    .map_err(|e| read_error(ctx, &path, e))?;
                if bytes.is_empty() {
                    return Ok(Value::Null);
                }
                let chunk = ctx.make_owned_uint8array(bytes)?;
                state.replace(Some(Some((file, regular))));
                return Ok(chunk);
            }
            let mut bytes = vec![0; size];
            loop {
                match file.read(&mut bytes) {
                    Ok(0) => return Ok(Value::Null),
                    Ok(n) => {
                        bytes.truncate(n);
                        let chunk = ctx.make_owned_uint8array(bytes)?;
                        state.replace(Some(Some((file, regular))));
                        return Ok(chunk);
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(read_error(ctx, &path, e)),
                }
            }
        }),
    ))
}

// Unlike node:fs.copyFile, Bun.write returns the number of bytes written
// and uses ordinary write permissions, not the source's executable bits.
pub(super) fn copy(ctx: &mut Ctx, _: Value, args: &[Value]) -> Result<Value, Value> {
    let [Value::Str(from), Value::Str(to), cb] = args else {
        return Err(ctx.make_error("TypeError", "Expected two paths and a callback"));
    };
    let (from, to) = (from.to_string(), to.to_string());
    dispatch(
        ctx,
        Some(cb.clone()),
        move || {
            let result = copy_bytes(&from, &to);
            (from, to, result)
        },
        |ctx, (from, to, result)| {
            result
                .map(|n| Value::Num(n as f64))
                .map_err(|(op, e)| match op {
                    "read" => read_error(ctx, &from, e),
                    _ => fs_error(ctx, op, &to, &e),
                })
        },
    )
}

fn copy_bytes(from: &str, to: &str) -> Result<u64, (&'static str, io::Error)> {
    let mut input = File::open(from).map_err(|e| ("read", e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let src = input.metadata().map_err(|e| ("read", e))?;
        if src.is_file() {
            let mut output = File::options()
                .write(true)
                .create(true)
                .truncate(false)
                .open(to)
                .map_err(|e| ("open", e))?;
            let dst = output.metadata().map_err(|e| ("open", e))?;
            if (src.dev(), src.ino()) == (dst.dev(), dst.ino()) {
                return Ok(src.len());
            }
            if dst.is_file() && dst.len() != 0 {
                output.set_len(0).map_err(|e| ("write", e))?;
            }
            return io::copy(&mut input, &mut output).map_err(|e| ("write", e));
        }
    }
    // Read before opening the destination on platforms without a portable
    // file identity check, and for special sources such as FIFOs.
    let mut bytes = Vec::new();
    input.read_to_end(&mut bytes).map_err(|e| ("read", e))?;
    std::fs::write(to, &bytes).map_err(|e| ("write", e))?;
    Ok(bytes.len() as u64)
}
