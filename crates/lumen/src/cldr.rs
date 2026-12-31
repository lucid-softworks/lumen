//! Position-independent locale tables. Only the pages used by Intl lookups
//! are touched at runtime, including when the CLI starts for a package command.

fn lookup(data: &'static [u8], key: &str) -> Option<&'static str> {
    let offset = |i: usize| u32::from_le_bytes(data[i * 4..][..4].try_into().unwrap()) as usize;
    let mut lo = 0;
    let mut hi = offset(0) / 4 - 1;
    while lo < hi {
        let mid = (lo + hi) / 2;
        let row = &data[offset(mid)..offset(mid + 1)];
        let sep = row.iter().rposition(|&b| b == 0)?;
        match row[..sep].cmp(key.as_bytes()) {
            std::cmp::Ordering::Less => lo = mid + 1,
            std::cmp::Ordering::Greater => hi = mid,
            std::cmp::Ordering::Equal => return std::str::from_utf8(&row[sep + 1..]).ok(),
        }
    }
    None
}

pub fn likely(key: &str) -> Option<&'static str> {
    lookup(include_bytes!(concat!(env!("OUT_DIR"), "/likely")), key)
}

pub fn month_name(loc: &str, cal: &str, width: &str, month: u8) -> Option<&'static str> {
    lookup(
        include_bytes!(concat!(env!("OUT_DIR"), "/months")),
        &format!("{loc}\0{cal}\0{width}\0{month}"),
    )
}

pub fn era_name(loc: &str, cal: &str, width: &str, era: &str) -> Option<&'static str> {
    lookup(
        include_bytes!(concat!(env!("OUT_DIR"), "/eras")),
        &[loc, cal, width, era].join("\0"),
    )
}

pub fn unit_pattern(loc: &str, unit: &str, style: &str, plural: &str) -> Option<&'static str> {
    lookup(
        include_bytes!(concat!(env!("OUT_DIR"), "/units")),
        &[loc, unit, style, plural].join("\0"),
    )
}

pub fn compact_pattern(loc: &str, style: &str, typ: &str, count: &str) -> Option<&'static str> {
    lookup(
        include_bytes!(concat!(env!("OUT_DIR"), "/compact")),
        &[loc, style, typ, count].join("\0"),
    )
}

pub fn relative_pattern(
    loc: &str,
    unit: &str,
    style: &str,
    kind: &str,
    count: &str,
) -> Option<&'static str> {
    lookup(
        include_bytes!(concat!(env!("OUT_DIR"), "/relative")),
        &[loc, unit, style, kind, count].join("\0"),
    )
}
