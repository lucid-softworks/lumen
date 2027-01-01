use super::*;

// Fragments use the same statement encoding and root 0. Workers read
// prefixes of one script so every source range is already absolute.
pub(crate) struct Part {
    statements: Vec<u8>,
    bodies: Vec<(u32, u32, u8)>,
    count: usize,
    offsets: Vec<u32>,
}

pub(crate) fn encode_part(
    body: &[Stmt],
    prefix: &str,
    loc: Option<Locations>,
    limit: usize,
) -> Option<Part> {
    let mut w = Writer::new(Some(limit));
    w.disk = true;
    w.index = Some(Vec::new());
    w.file = loc.is_some();
    for stmt in body {
        enc_stmt(&mut w, stmt);
    }
    if w.failed || !matches!(w.source_roots.as_slice(), [root] if &**root == prefix) {
        return None;
    }
    Some(Part {
        statements: w.buf,
        bodies: w.index?,
        count: body.len(),
        offsets: loc.map(|l| l.offsets).unwrap_or_default(),
    })
}

pub(crate) struct Image {
    pub(crate) bytes: Rc<Bytes>,
    bodies: BodyDirectory,
}

impl Image {
    /// Only the encoder can construct this directory. File loads must
    /// discover and validate boundaries independently. Portable bytecode
    /// is still verified on first use, including on the writing engine.
    pub(crate) fn decode(
        &self,
        source: &str,
        locations: Option<&mut Locations>,
    ) -> Option<Vec<Stmt>> {
        decode_backing(
            self.bytes.clone(),
            &[],
            locations,
            Some(source),
            Some(self.bodies.clone()),
        )
        .ok()
    }
}

pub(crate) fn join_parts(parts: Vec<Part>, located: bool, limit: usize) -> Option<Image> {
    let mut w = Writer::new(Some(limit));
    let count = parts.iter().map(|p| p.count).sum::<usize>();
    w.buf.reserve(
        parts.iter().map(|p| p.statements.len()).sum::<usize>()
            + 32
            + if located { count * 4 } else { 0 },
    );
    let at = write_header(&mut w);
    if located {
        w.uv(count as u64);
        for part in &parts {
            if part.offsets.len() != part.count {
                return None;
            }
            for &offset in &part.offsets {
                w.uv(offset as u64);
            }
        }
    }
    w.uv(count as u64);
    let mut bodies = Vec::with_capacity(parts.iter().map(|p| p.bodies.len()).sum());
    for part in parts {
        let start = w.buf.len();
        bodies.extend(
            part.bodies
                .into_iter()
                .map(|(a, b, _)| (start + a as usize, start + b as usize)),
        );
        w.bytes(&part.statements);
    }
    // The encoder visits nested bodies in postorder.
    bodies.sort_unstable_by_key(|&(start, _)| start);
    let table = w.buf.len() as u64;
    w.uv(1);
    if w.failed {
        return None;
    }
    w.buf[at..at + 8].copy_from_slice(&table.to_le_bytes());
    Some(Image {
        bytes: Rc::new(Bytes::Plain(Cow::Owned(w.buf))),
        bodies: Rc::new(RefCell::new(bodies)),
    })
}
