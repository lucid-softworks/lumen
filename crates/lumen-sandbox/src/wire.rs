// Both peers bound frames before allocating, even if the worker is compromised.
use std::io::{self, Read, Write};

pub const MAX_BYTES: usize = 1024 * 1024;
pub const CALL: u8 = 1;
pub const VALUE: u8 = 2;
pub const ERROR: u8 = 3;

pub fn send(out: &mut impl Write, text: &str) -> io::Result<()> {
    if text.len() > MAX_BYTES {
        return Err(io::Error::other("sandbox message exceeds 1 MiB"));
    }
    out.write_all(&(text.len() as u32).to_le_bytes())?;
    out.write_all(text.as_bytes())?;
    out.flush()
}

pub fn receive(input: &mut impl Read) -> io::Result<String> {
    let mut header = [0; 4];
    input.read_exact(&mut header)?;
    let len = u32::from_le_bytes(header) as usize;
    if len > MAX_BYTES {
        return Err(io::Error::other("sandbox message exceeds 1 MiB"));
    }
    let mut bytes = vec![0; len];
    input.read_exact(&mut bytes)?;
    String::from_utf8(bytes).map_err(io::Error::other)
}

pub fn tag(input: &mut impl Read) -> io::Result<u8> {
    let mut byte = [0];
    input.read_exact(&mut byte)?;
    Ok(byte[0])
}
