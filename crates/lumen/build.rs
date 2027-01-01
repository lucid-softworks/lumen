// Include every engine source in the cache identity: parser fixes must invalidate old ASTs
// even when the package version is unchanged in a development checkout.
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    path::Path,
};
fn hash_tree(dir: &Path, hash: &mut DefaultHasher) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            hash_tree(&path, hash);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            path.hash(hash);
            std::fs::read(path).unwrap().hash(hash);
        }
    }
}
// The generated CLDR sources are lookup fixtures for the build, not pointer
// arrays in the executable. Each table starts with N+1 little-endian offsets
// into sorted, NUL-separated UTF-8 rows. Preserve the first match for duplicate keys.
#[cfg(feature="intl")]
#[allow(dead_code)]
#[rustfmt::skip]
#[path="src/cldr_dates.rs"]
mod dates;
#[cfg(feature="intl")]
#[allow(dead_code)]
#[rustfmt::skip]
#[path="src/cldr_units.rs"]
mod units;
#[cfg(feature="intl")]
#[allow(dead_code)]
#[rustfmt::skip]
#[path="src/cldr_likely.rs"]
mod likely;
#[cfg(feature="intl")]
#[allow(dead_code)]
#[rustfmt::skip]
#[path="src/cldr_compact.rs"]
mod compact;
#[cfg(feature="intl")]
#[allow(dead_code)]
#[rustfmt::skip]
#[path="src/cldr_relative.rs"]
mod relative;

#[cfg(feature = "intl")]
fn pack(name: &str, rows: impl Iterator<Item = (String, &'static str)>) {
    let mut table = std::collections::BTreeMap::new();
    for (key, value) in rows {
        table.entry(key).or_insert(value);
    }
    let last = table.len() * 4;
    let mut data = vec![0; last + 4];
    for (i, (key, value)) in table.into_iter().enumerate() {
        let offset = u32::try_from(data.len()).unwrap();
        data[i * 4..][..4].copy_from_slice(&offset.to_le_bytes());
        data.extend(key.as_bytes());
        data.push(0);
        data.extend(value.as_bytes());
    }
    let end = u32::try_from(data.len()).unwrap();
    data[last..last + 4].copy_from_slice(&end.to_le_bytes());
    std::fs::write(
        Path::new(&std::env::var_os("OUT_DIR").unwrap()).join(name),
        data,
    )
    .unwrap();
}

fn main() {
    #[cfg(feature = "intl")]
    {
        pack(
            "months",
            dates::MONTHS
                .iter()
                .map(|&(l, c, w, m, v)| (format!("{l}\0{c}\0{w}\0{m}"), v)),
        );
        pack(
            "eras",
            dates::ERAS
                .iter()
                .map(|&(l, c, w, e, v)| ([l, c, w, e].join("\0"), v)),
        );
        pack(
            "units",
            units::UNIT_PATTERNS
                .iter()
                .map(|&(l, u, s, p, v)| ([l, u, s, p].join("\0"), v)),
        );
        pack(
            "likely",
            likely::LIKELY.iter().map(|&(k, v)| (k.to_owned(), v)),
        );
        pack(
            "compact",
            compact::COMPACT_PATTERNS
                .iter()
                .map(|&(l, s, t, c, v)| ([l, s, t, c].join("\0"), v)),
        );
        pack(
            "relative",
            relative::RELATIVE_PATTERNS
                .iter()
                .map(|&(l, u, s, k, c, v)| ([l, u, s, k, c].join("\0"), v)),
        );
    }

    println!("cargo:rerun-if-changed=src");
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap();
    // Stable AVX-512BW intrinsics arrived one release after our MSRV.
    // Unknown toolchains keep the SSE2 / AVX2 and portable implementations.
    println!("cargo:rustc-check-cfg=cfg(lumen_avx512)");
    if arch == "x86_64" {
        let version = std::process::Command::new(std::env::var_os("RUSTC").unwrap())
            .arg("--version")
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok());
        let release = version.as_deref().and_then(|s| {
            let mut fields = s.split_whitespace().nth(1)?.split('.');
            Some((
                fields.next()?.parse::<u32>().ok()?,
                fields.next()?.parse::<u32>().ok()?,
            ))
        });
        if release.is_some_and(|v| v >= (1, 89)) {
            println!("cargo:rustc-cfg=lumen_avx512");
        }
    }
    for (name, enabled) in [
        ("lumen_jit", matches!(arch.as_str(), "x86_64" | "aarch64")),
        ("lumen_x64", arch == "x86_64"),
        (
            "lumen_reflink",
            os == "linux"
                && matches!(arch.as_str(), "x86_64" | "aarch64")
                && std::env::var("CARGO_CFG_TARGET_POINTER_WIDTH").as_deref() == Ok("64"),
        ),
        ("lumen_arm64", arch == "aarch64"),
        (
            "lumen_class_pages",
            (os == "linux" && arch == "x86_64") || (os == "macos" && arch == "aarch64"),
        ),
    ] {
        println!("cargo:rustc-check-cfg=cfg({name})");
        if enabled && matches!(os.as_str(), "linux" | "macos" | "windows") {
            println!("cargo:rustc-cfg={name}");
        }
    }
    let mut hash = DefaultHasher::new();
    hash_tree(Path::new("src"), &mut hash);
    println!(
        "cargo:rustc-env=LUMEN_PARSE_CACHE_BUILD_ID={:016x}",
        hash.finish()
    );
}
