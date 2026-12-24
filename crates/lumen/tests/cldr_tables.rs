// The build script indexes generated data by its original lookup keys.
#![cfg(feature = "intl")]

#[rustfmt::skip]
#[path = "../src/cldr_dates.rs"]
mod dates;
#[rustfmt::skip]
#[path = "../src/cldr_likely.rs"]
mod likely;
#[rustfmt::skip]
#[path = "../src/cldr_units.rs"]
mod units;
#[rustfmt::skip]
#[path = "../src/cldr_compact.rs"]
mod compact;
#[rustfmt::skip]
#[path = "../src/cldr_relative.rs"]
mod relative;
#[path = "../src/cldr.rs"]
mod packed;

#[test]
fn packed_tables_preserve_all_generated_lookups() {
    for &(key, _) in &likely::LIKELY {
        assert_eq!(packed::likely(key), likely::likely(key));
    }
    for &(l, c, w, m, _) in &dates::MONTHS {
        assert_eq!(
            packed::month_name(l, c, w, m),
            dates::month_name(l, c, w, m)
        );
    }
    for &(l, c, w, e, _) in &dates::ERAS {
        assert_eq!(packed::era_name(l, c, w, e), dates::era_name(l, c, w, e));
    }
    for &(l, u, s, p, _) in &units::UNIT_PATTERNS {
        assert_eq!(
            packed::unit_pattern(l, u, s, p),
            units::unit_pattern(l, u, s, p)
        );
    }
    for &(l, s, t, c, _) in &compact::COMPACT_PATTERNS {
        assert_eq!(
            packed::compact_pattern(l, s, t, c),
            compact::compact_pattern(l, s, t, c)
        );
    }
    for &(l, u, s, k, c, _) in &relative::RELATIVE_PATTERNS {
        assert_eq!(
            packed::relative_pattern(l, u, s, k, c),
            relative::relative_pattern(l, u, s, k, c)
        );
    }
    assert_eq!(packed::likely("not-a-locale"), None);
    assert_eq!(packed::month_name("en", "gregory", "short", 13), None);
}
