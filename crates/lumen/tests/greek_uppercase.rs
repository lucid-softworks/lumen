//! `toLocaleUpperCase("el")` follows ICU's Greek uppercasing (CLDR `el-Upper`).
#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn greek_uppercase_removes_accents_and_breathings() {
    let source = r#"
        const hex = (s) => Array.from(s, (c) => c.codePointAt(0).toString(16)).join(' ');
        function same(input, expected, locale = 'el') {
            const actual = input.toLocaleUpperCase(locale);
            if (actual !== expected) {
                throw new Error(hex(input) + ': got ' + hex(actual) + ', expected ' + hex(expected));
            }
        }

        // Breathings, accents, macron and breve are removed.
        same('ὐ', 'Υ');
        same('ἀἁἂἃἄἅἆἇ', 'ΑΑΑΑΑΑΑΑ');
        same('ᾰᾱὰάᾶ', 'ΑΑΑΑΑ');
        same('ῤῥῬ', 'ΡΡΡ');
        same('Ἐπειδὴ ἡ ἀναγνώριση', 'ΕΠΕΙΔΗ Η ΑΝΑΓΝΩΡΙΣΗ');
        same('άδικος, κείμενο, ίριδα', 'ΑΔΙΚΟΣ, ΚΕΙΜΕΝΟ, ΙΡΙΔΑ');
        same('Αέρας, Μυστήριο, Ωραίο', 'ΑΕΡΑΣ, ΜΥΣΤΗΡΙΟ, ΩΡΑΙΟ');
        same('Νέο, Δημιουργία', 'ΝΕΟ, ΔΗΜΙΟΥΡΓΙΑ');
        // Combining Greek diacritics after a Greek letter are removed too.
        same('υ\u0313', 'Υ');
        same('α\u0301\u0313\u0304', 'Α');
        same('β\u0301', 'Β');
        // Other letters keep their marks, and so do Greek letters before other marks.
        same('a\u0301', 'A\u0301');
        same('α\u0327', 'Α\u0327');
        same('ϣ\u0301', 'Ϣ\u0301');

        // A dialytika is kept, precomposed where a capital exists.
        same('Μαΐου, Πόρος, Ρύθμιση', 'ΜΑΪΟΥ, ΠΟΡΟΣ, ΡΥΘΜΙΣΗ');
        same('ΰ, Τηρώ, Μάιος', 'Ϋ, ΤΗΡΩ, ΜΑΪΟΣ');
        same('ϊ\u0301', 'Ϊ');
        same('ι\u0308', 'Ι\u0308');
        same('ϔ', 'ϒ\u0308');
        // One is added to an iota or upsilon after an accented vowel.
        same('άυλος', 'ΑΫΛΟΣ');
        same('ΑΫΛΟΣ', 'ΑΫΛΟΣ');
        same('Ελάτε να φάτε τα καλύτερα παϊδάκια!', 'ΕΛΑΤΕ ΝΑ ΦΑΤΕ ΤΑ ΚΑΛΥΤΕΡΑ ΠΑΪΔΑΚΙΑ!');
        same('Μαΐου, τρόλεϊ', 'ΜΑΪΟΥ, ΤΡΟΛΕΪ');
        same('ρωμέικα', 'ΡΩΜΕΪΚΑ');
        same('ε\u0301ι', 'ΕΙ\u0308');
        same('ϓι', 'ϒΙ');

        // The disjunctive ή keeps its tonos only as a separate word.
        same('Άκλιτα ρήματα ή άκλιτες μετοχές', 'ΑΚΛΙΤΑ ΡΗΜΑΤΑ Ή ΑΚΛΙΤΕΣ ΜΕΤΟΧΕΣ');
        same('νομικοῦ ἢ διεθνοῦς', 'ΝΟΜΙΚΟΥ Ή ΔΙΕΘΝΟΥΣ');
        same('Το ένα ή το άλλο.', 'ΤΟ ΕΝΑ Ή ΤΟ ΑΛΛΟ.');
        same('ή.', 'Ή.');
        same('η\u0301', 'Η\u0301');
        same('ήα', 'ΗΑ');
        same('αή', 'ΑΗ');

        // An ypogegrammeni becomes a capital iota.
        same('ᾳ', 'ΑΙ');
        same('ᾼ', 'ΑΙ');
        same('ᾷ', 'ΑΙ');
        same('ῃ', 'ΗΙ');
        same('ω\u0345', 'ΩΙ');
        same('\u0345', 'Ι');

        // Final sigma, the ohm sign and other Greek letters.
        same('ς', 'Σ');
        same('\u2126', 'Ω');
        same('ϐϑϕϖϰϱϲϵ', 'ΒΘΦΠΚΡϹΕ');

        // Language tags, and the root mapping for other locales.
        same('ὐ', 'Υ', 'el-GR');
        same('ὐ', 'Υ', ['el', 'en']);
        same('ὐ', 'Υ\u0313', 'en');
        same('ὐ', 'Υ\u0313', ['en', 'el']);
        if ('ὐά'.toUpperCase() !== 'Υ\u0313Ά') throw new Error('toUpperCase changed');
        'passed'
    "#;

    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(source, false).unwrap() {
            Completion::Value(value) => assert_eq!(value, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
