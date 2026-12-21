//! HPACK for registry GETs. Request literals never enter the encoder table.
use super::tables::{CODES, LENGTHS, STATIC};
use std::{collections::VecDeque, sync::OnceLock};
type Result<T> = std::result::Result<T, &'static str>;

fn integer(out: &mut Vec<u8>, mut n: usize, mask: u8) {
    if n < mask as usize {
        out.push(n as u8);
        return;
    }
    out.push(mask);
    n -= mask as usize;
    while n >= 128 {
        out.push((n as u8 & 127) | 128);
        n >>= 7;
    }
    out.push(n as u8);
}

pub(super) fn request(host: &str, path: &str, accept: &str, gzip: bool) -> Vec<u8> {
    let mut block = vec![0x82, 0x87]; // GET, https
    let mut field = |index, value: &str| {
        integer(&mut block, index, 15);
        integer(&mut block, value.len(), 127);
        block.extend_from_slice(value.as_bytes());
    };
    field(1, host);
    field(4, path);
    field(19, accept);
    field(58, concat!("lumen/", env!("CARGO_PKG_VERSION")));
    if gzip {
        field(16, "gzip");
    }
    block
}

fn byte(input: &mut &[u8]) -> Result<u8> {
    let (&b, rest) = input.split_first().ok_or("short HPACK block")?;
    *input = rest;
    Ok(b)
}

fn number(input: &mut &[u8], mask: u8) -> Result<usize> {
    let mut n = (byte(input)? & mask) as usize;
    if n < mask as usize {
        return Ok(n);
    }
    for shift in [0, 7, 14, 21] {
        let b = byte(input)?;
        n += ((b & 127) as usize) << shift;
        if b < 128 {
            return Ok(n);
        }
    }
    Err("oversized HPACK integer")
}

#[derive(Default)]
struct Node {
    next: [usize; 2],
    symbol: Option<usize>,
}
fn huffman(bytes: &[u8]) -> Result<Vec<u8>> {
    static TREE: OnceLock<Vec<Node>> = OnceLock::new();
    let tree = TREE.get_or_init(|| {
        let mut nodes = vec![Node::default()];
        for (sym, &code) in CODES.iter().enumerate() {
            let mut at = 0;
            for shift in (0..LENGTHS[sym]).rev() {
                let bit = ((code >> shift) & 1) as usize;
                if nodes[at].next[bit] == 0 {
                    nodes[at].next[bit] = nodes.len();
                    nodes.push(Node::default());
                }
                at = nodes[at].next[bit];
            }
            nodes[at].symbol = Some(sym);
        }
        nodes
    });
    let (mut at, mut pending, mut ones) = (0, 0, true);
    let mut out = Vec::with_capacity(bytes.len() * 3 / 2);
    for &b in bytes {
        for shift in (0..8).rev() {
            let bit = (b >> shift) & 1;
            at = tree[at].next[bit as usize];
            pending += 1;
            ones &= bit == 1;
            if let Some(sym) = tree[at].symbol {
                out.push(u8::try_from(sym).map_err(|_| "HPACK EOS")?);
                (at, pending, ones) = (0, 0, true);
            }
        }
    }
    if pending > 7 || !ones {
        return Err("invalid HPACK padding");
    }
    Ok(out)
}

fn string(input: &mut &[u8]) -> Result<Vec<u8>> {
    let coded = input.first().is_some_and(|b| b & 128 != 0);
    let len = number(input, 127)?;
    let (value, rest) = input.split_at_checked(len).ok_or("short HPACK string")?;
    *input = rest;
    if coded {
        huffman(value)
    } else {
        Ok(value.to_vec())
    }
}

type Field = (Vec<u8>, Vec<u8>);
pub(super) struct Decoder {
    table: VecDeque<Field>,
    used: usize,
    limit: usize,
}

#[derive(Default, Debug)]
pub(super) struct Headers {
    pub status: Option<u16>,
    pub length: Option<usize>,
    pub coding: Option<String>,
}

impl Decoder {
    pub fn new() -> Self {
        Self {
            table: VecDeque::new(),
            used: 0,
            limit: 4096,
        }
    }
    fn evict(&mut self) {
        while self.used > self.limit {
            let (k, v) = self.table.pop_back().unwrap();
            self.used -= 32 + k.len() + v.len();
        }
    }
    fn field(&self, index: usize) -> Result<Field> {
        if index == 0 {
            return Err("zero HPACK index");
        }
        if let Some((k, v)) = STATIC.get(index) {
            return Ok((k.as_bytes().to_vec(), v.as_bytes().to_vec()));
        }
        self.table
            .get(index - STATIC.len())
            .cloned()
            .ok_or("unknown HPACK index")
    }
    pub fn decode(&mut self, mut input: &[u8]) -> Result<Headers> {
        let mut headers = Headers::default();
        let mut size = 0;
        while let Some(&b) = input.first() {
            let (name, value) = if b & 128 != 0 {
                self.field(number(&mut input, 127)?)?
            } else if b & 0xe0 == 0x20 {
                let limit = number(&mut input, 31)?;
                if size != 0 || limit > 4096 {
                    return Err("invalid HPACK table update");
                }
                self.limit = limit;
                self.evict();
                continue;
            } else {
                let insert = b & 64 != 0;
                let index = number(&mut input, if insert { 63 } else { 15 })?;
                let name = if index == 0 {
                    string(&mut input)?
                } else {
                    self.field(index)?.0
                };
                let value = string(&mut input)?;
                if insert {
                    self.used += 32 + name.len() + value.len();
                    self.table.push_front((name.clone(), value.clone()));
                    self.evict();
                }
                (name, value)
            };
            if name.is_empty()
                || name.iter().any(u8::is_ascii_uppercase)
                || value.iter().any(|b| matches!(b, 0 | 10 | 13))
            {
                return Err("invalid response header");
            }
            let text = || std::str::from_utf8(&value).map_err(|_| "invalid header text");
            match name.as_slice() {
                b":status" if size == 0 && value.len() == 3 => {
                    headers.status = Some(text()?.parse().map_err(|_| "bad status")?)
                }
                [b':', ..] | b"connection" | b"transfer-encoding" => {
                    return Err("unexpected HTTP/2 header")
                }
                b"content-length" => {
                    let n = text()?.parse().map_err(|_| "invalid content length")?;
                    if headers.length.replace(n).is_some() {
                        return Err("duplicate length");
                    }
                }
                b"content-encoding" if headers.coding.is_some() => return Err("duplicate coding"),
                b"content-encoding" => headers.coding = Some(text()?.into()),
                _ => (),
            }
            size += 32 + name.len() + value.len();
            if size > 65536 {
                return Err("response headers too large");
            }
        }
        Ok(headers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hpack_vectors_and_invalid_codes() {
        assert_eq!(
            huffman(&[0xf1, 0xe3, 0xc2, 0xe5, 0xf2, 0x3a, 0x6b, 0xa0, 0xab, 0x90, 0xf4, 0xff])
                .unwrap(),
            b"www.example.com"
        );
        assert!(huffman(&[255; 4]).is_err());
        assert!(huffman(&[0]).is_err());
        let mut d = Decoder::new();
        let head = d.decode(&[0x88, 0x5c, 1, b'5']).unwrap();
        assert_eq!(head.status, Some(200));
        assert_eq!(d.decode(&[0x88, 0xbe]).unwrap().length, Some(5));
        assert!(d.decode(&[0x88, 0xbe, 0xbe]).is_err());
        assert!(d.decode(&[0x20, 0xbe]).is_err());
        assert!(d.decode(&[0xff, 0x80]).is_err());
    }
}
