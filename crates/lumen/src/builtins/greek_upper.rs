//! Greek (`el`) uppercasing for `String.prototype.toLocaleUpperCase`.
//!
//! ICU's Greek uppercasing (`GreekUpper`): uppercase letters drop
//! their accents and breathings, so `ά`, `ἀ` and `ὐ` become `Α`, `Α` and `Υ`. A few marks
//! survive:
//!
//! - A dialytika stays (`ϊ` → `Ϊ`), and one is added to `Ι`/`Υ` after an accented vowel so the
//!   two vowels still read separately (`άι` → `ΑΪ`).
//! - The disjunctive `ή` ("or"), standing alone, keeps its tonos (`ή` → `Ή`).
//! - An ypogegrammeni (iota subscript) becomes a trailing capital iota (`ᾳ` → `ΑΙ`).
//!
//! Each letter's base, accent and dialytika come from its canonical decomposition, which gives
//! the same per-letter data as ICU's tables.
//!
//! The algorithm follows ICU4C's `GreekUpper::toUpper` (icu4c/source/common/ustrcase.cpp),
//! © 2016 and later Unicode, Inc. and others, Unicode License V3:
//! <https://www.unicode.org/license.txt>

use crate::unicode_props::lookup;

// Letter data, from the letter itself and from the combining marks that follow it.
const HAS_VOWEL: u32 = 1;
const HAS_YPOGEGRAMMENI: u32 = 1 << 1;
const HAS_ACCENT: u32 = 1 << 2;
const HAS_DIALYTIKA: u32 = 1 << 3;
// Only from combining marks: a dialytika that stays a combining mark in the output.
const HAS_COMBINING_DIALYTIKA: u32 = 1 << 4;
// Breathings, macron, breve and koronis: removed without further effect.
const HAS_OTHER_GREEK_DIACRITIC: u32 = 1 << 5;
const HAS_EITHER_DIALYTIKA: u32 = HAS_DIALYTIKA | HAS_COMBINING_DIALYTIKA;

// State carried from the previous character.
const AFTER_CASED: u8 = 1;
const AFTER_VOWEL_WITH_PRECOMPOSED_ACCENT: u8 = 1 << 1;
const AFTER_VOWEL_WITH_COMBINING_ACCENT: u8 = 1 << 2;

type Ranges = &'static [(u32, u32)];

fn in_ranges(ranges: Ranges, cp: u32) -> bool {
    ranges
        .binary_search_by(|&(lo, hi)| {
            if hi < cp {
                std::cmp::Ordering::Less
            } else if lo > cp {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// How a character takes part in the word-boundary test for the disjunctive `ή`.
#[derive(Clone, Copy, PartialEq)]
enum CaseType {
    /// Case_Ignorable characters are transparent, even when they are also cased.
    Ignorable,
    Cased,
    Uncased,
}

struct Props {
    cased: Ranges,
    case_ignorable: Ranges,
}

impl Props {
    fn new() -> Self {
        Props {
            cased: lookup("Cased", None).unwrap_or(&[]),
            case_ignorable: lookup("Case_Ignorable", None).unwrap_or(&[]),
        }
    }

    fn case_type(&self, c: char) -> CaseType {
        let cp = c as u32;
        if in_ranges(self.case_ignorable, cp) {
            CaseType::Ignorable
        } else if in_ranges(self.cased, cp) {
            CaseType::Cased
        } else {
            CaseType::Uncased
        }
    }

    /// The Final_Sigma-style lookahead: skipping case-ignorable characters, is the next
    /// character cased?
    fn followed_by_cased(&self, chars: &[char]) -> bool {
        for &c in chars {
            match self.case_type(c) {
                CaseType::Ignorable => {}
                CaseType::Cased => return true,
                CaseType::Uncased => return false,
            }
        }
        false
    }

    /// The uppercase base letter and data of a Greek letter, or `None` for characters that use
    /// the default full uppercase mapping. Covers the cased Greek-script letters of the Greek
    /// and Coptic block (not the Coptic letters U+03E2..U+03EF), Greek Extended, and the ohm sign.
    fn letter(&self, c: char) -> Option<(char, u32)> {
        let cp = c as u32;
        if !matches!(cp, 0x0370..=0x03E1 | 0x03F0..=0x03FF | 0x1F00..=0x1FFF | 0x2126)
            || !in_ranges(self.cased, cp)
        {
            return None;
        }
        let decomposed = crate::unicode_norm_impl::decompose(&[cp], false);
        let (&base, marks) = decomposed.split_first()?;
        if !matches!(base, 0x0370..=0x03FF) {
            return None;
        }
        let base = char::from_u32(base)?;
        let mut upper_mapping = base.to_uppercase();
        let upper = match (upper_mapping.next(), upper_mapping.next()) {
            (Some(u), None) => u,
            _ => base,
        };
        let mut data = 0;
        if matches!(upper, 'Α' | 'Ε' | 'Η' | 'Ι' | 'Ο' | 'Υ' | 'Ω') {
            data |= HAS_VOWEL;
        }
        for &m in marks {
            data |= match m {
                0x0300 | 0x0301 | 0x0342 => HAS_ACCENT,
                0x0308 => HAS_DIALYTIKA,
                0x0345 => HAS_YPOGEGRAMMENI,
                _ => 0,
            };
        }
        Some((upper, data))
    }
}

/// The data of a combining mark following a Greek letter (0 when it is not a Greek diacritic).
/// Circumflex, tilde and inverted breve can be used in place of the perispomeni.
fn diacritic(c: char) -> u32 {
    match c {
        '\u{0300}' | '\u{0301}' | '\u{0342}' | '\u{0302}' | '\u{0303}' | '\u{0311}' => HAS_ACCENT,
        '\u{0308}' => HAS_COMBINING_DIALYTIKA,
        '\u{0344}' => HAS_COMBINING_DIALYTIKA | HAS_ACCENT,
        '\u{0345}' => HAS_YPOGEGRAMMENI,
        '\u{0304}' | '\u{0306}' | '\u{0313}' | '\u{0314}' | '\u{0343}' => HAS_OTHER_GREEK_DIACRITIC,
        _ => 0,
    }
}

/// Uppercase `s` with the Greek rules.
pub(super) fn to_upper(s: &str) -> String {
    let props = Props::new();
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut state = 0;
    let mut k = 0;
    while k < chars.len() {
        let c = chars[k];
        let mut next = k + 1;
        let mut next_state = match props.case_type(c) {
            CaseType::Ignorable => state & AFTER_CASED,
            CaseType::Cased => AFTER_CASED,
            CaseType::Uncased => 0,
        };
        let Some((mut upper, mut data)) = props.letter(c) else {
            out.extend(c.to_uppercase());
            k = next;
            state = next_state;
            continue;
        };
        // Add a dialytika to an iota or upsilon after a vowel whose accent was removed, unless
        // that vowel also had a dialytika. It stays precomposed only when the accent was.
        if data & HAS_VOWEL != 0
            && matches!(upper, 'Ι' | 'Υ')
            && state & (AFTER_VOWEL_WITH_PRECOMPOSED_ACCENT | AFTER_VOWEL_WITH_COMBINING_ACCENT)
                != 0
        {
            data |= if state & AFTER_VOWEL_WITH_PRECOMPOSED_ACCENT != 0 {
                HAS_DIALYTIKA
            } else {
                HAS_COMBINING_DIALYTIKA
            };
        }
        let precomposed_accent = data & HAS_ACCENT != 0;
        let mut ypogegrammeni = usize::from(data & HAS_YPOGEGRAMMENI != 0);
        // Remove the Greek combining diacritics that follow the letter.
        while let Some(&m) = chars.get(next) {
            let d = diacritic(m);
            if d == 0 {
                break;
            }
            data |= d;
            if d & HAS_YPOGEGRAMMENI != 0 {
                ypogegrammeni += 1;
            }
            next += 1;
        }
        if data & (HAS_VOWEL | HAS_ACCENT | HAS_DIALYTIKA) == HAS_VOWEL | HAS_ACCENT {
            next_state |= if precomposed_accent {
                AFTER_VOWEL_WITH_PRECOMPOSED_ACCENT
            } else {
                AFTER_VOWEL_WITH_COMBINING_ACCENT
            };
        }
        let mut add_tonos = false;
        if upper == 'Η'
            && data & HAS_ACCENT != 0
            && ypogegrammeni == 0
            && state & AFTER_CASED == 0
            && !props.followed_by_cased(&chars[next..])
        {
            // The disjunctive "or" keeps its tonos, with the same word boundary as Final_Sigma.
            if precomposed_accent {
                upper = 'Ή';
            } else {
                add_tonos = true;
            }
        } else if data & HAS_DIALYTIKA != 0 {
            // Keep a vowel with dialytika precomposed where a capital exists.
            let precomposed = match upper {
                'Ι' => Some('Ϊ'),
                'Υ' => Some('Ϋ'),
                _ => None,
            };
            if let Some(p) = precomposed {
                upper = p;
                data &= !HAS_EITHER_DIALYTIKA;
            }
        }
        out.push(upper);
        if data & HAS_EITHER_DIALYTIKA != 0 {
            out.push('\u{0308}');
        }
        if add_tonos {
            out.push('\u{0301}');
        }
        out.extend(std::iter::repeat_n('Ι', ypogegrammeni));
        k = next;
        state = next_state;
    }
    out
}
