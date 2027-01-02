#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

// Expected values come from Node.js 26.15.1 (ICU), not from Lumen's output.
#[test]
fn collator_orders_non_decomposing_latin_letters_like_node() {
    let script = r#"
        function expect(actual, expected) {
          if (actual !== expected) throw new Error(JSON.stringify(actual) + " !== " + JSON.stringify(expected));
        }
        const sort = (locale, letters, usage) => [...letters].sort(new Intl.Collator(locale, { usage }).compare).join("");
        // The results at the base, accent, case and variant sensitivities.
        const levels = (locale, a, b, usage) => ["base", "accent", "case", "variant"]
          .map((sensitivity) => new Intl.Collator(locale, { usage, sensitivity }).compare(a, b)).join();

        // The root order is the default, also for languages that resolve to en.
        for (const locale of [undefined, "en", "de", "pt", "nl", "ko", "fr-CA", "he", "xx"])
          for (const usage of ["sort", "search"]) expect(sort(locale, "zßtsaøł", usage), "ałøsßtz");
        expect(sort("en", "øœþðłßæđıŧħŋĸĳŉ"), "æđðħĳıłŋøœĸßŧþŉ");
        expect(levels("en", "ß", "ss"), "0,1,0,1");
        expect(levels("en", "ſ", "s"), "0,1,0,1");
        expect(levels("en", "ł", "l"), "0,1,0,1");
        expect(levels("en", "ĳ", "ij"), "0,0,0,1");
        expect(levels("en", "æ", "Æ"), "0,0,-1,-1");

        // Languages that move some of the letters.
        expect(sort("sv", "zöäæåøa"), "azåäæöø");
        expect(levels("sv", "ü", "y"), "0,1,0,1");
        // CLDR's Swedish thorn is a th expansion with a distinct tertiary weight on the t.
        for (const usage of ["sort", "search"]) {
          for (const locale of ["sv", "sv-SE", "sv-FI"]) {
            expect(levels(locale, "þ", "th", usage), "0,0,0,1");
            expect(levels(locale, "Þ", "TH", usage), "0,0,0,1");
            expect(levels(locale, "aþr", "aths", usage), "-1,-1,-1,-1");
            expect(levels(locale, "éþ", "e\u0301th", usage), "0,0,0,1");
            const words = ["þ", "TH", "tH", "Þ", "th", "Th"];
            for (const [caseFirst, result] of [["lower", "th,tH,þ,Th,TH,Þ"], ["upper", "TH,Th,Þ,tH,th,þ"]]) {
              expect([...words].sort(new Intl.Collator(locale, {usage, caseFirst}).compare).join(), result);
            }
          }
        }
        for (const locale of ["sv-u-co-eor", "sv-u-co-emoji"]) {
          expect(levels(locale, "þ", "th", "sort"), "1,1,1,1");
          expect(levels(locale, "þ", "th", "search"), "0,0,0,1");
        }
        expect(levels("en", "þ", "th"), "1,1,1,1");
        expect(sort("es", "oñn"), "nño");
        expect(sort("pl", "złlmżźŀ"), "lŀłmzźż");
        expect(levels("pl", "ł", "l", "search"), "0,1,0,1");
        expect(levels("ca", "ŀ", "lz", "search"), "1,1,1,1");
        expect(levels("ca", "ŀ", "m", "search"), "-1,-1,-1,-1");
        for (const locale of ["hr", "sl", "sr-Latn"]) expect(["đ", "dz", "e"].sort(new Intl.Collator(locale).compare).join(), "dz,đ,e");
        for (const locale of ["da", "nb", "is", "fi"]) expect(sort(locale, "æzb"), "bzæ");
        // The first locale with a known order decides.
        expect(sort(["xx", "sv"], "zöa"), "azö");

        // These Extended-B letters have primary weights, even after an ASCII prefix with a suffix.
        for (const usage of ["sort", "search"]) {
          for (const [before, after] of [
            ["fzz", "ƒ"], ["ƒ", "g"], ["gzz", "ǥ"], ["ǥ", "h"],
            ["yzz", "ȝ"], ["ȝ", "z"], ["þzz", "ƿ"], ["ƿzz", "ŉ"]
          ]) expect(levels("en", before, after, usage), "-1,-1,-1,-1");
          for (const [lower, upper] of [["ƒ", "Ƒ"], ["ǥ", "Ǥ"], ["ȝ", "Ȝ"], ["ƿ", "Ƿ"]])
            expect(levels("en", lower, upper, usage), "0,0,-1,-1");
          expect(sort("sv", "öäåŉƿz", usage), "zƿŉåäö");
        }
        expect(sort("pl", "ŉƿþżźz"), "zźżþƿŉ");

        const words = ["a", "ae", "Æ", "ß", "ss", "ſ", "s", "ø", "o", "ö", "ł", "l", "ŀ", "ñ", "nz", "ı", "ĳ", "ij", "þ", "z", "å", "đ"];
        for (const locale of ["en", "sv", "es", "pl", "hr", "da"]) {
          for (const sensitivity of ["base", "accent", "case", "variant"]) {
            const { compare } = new Intl.Collator(locale, { sensitivity });
            const sorted = [...words].sort(compare);
            sorted.forEach((x, i) => sorted.forEach((y, j) => {
              expect(compare(x, y), -compare(y, x));
              if (i < j) expect(compare(x, y) <= 0, true);
            }));
          }
        }
        "passed"
    "#;
    for tier in [Tier::Interp, Tier::Bytecode, Tier::Jit] {
        let mut engine = Engine::new();
        engine.set_tier(tier);
        engine.set_tier_threshold(0);
        match engine.eval(script, false).unwrap() {
            Completion::Value(result) => assert_eq!(result, "passed", "{tier:?}"),
            Completion::Throw { name, message } => panic!("{tier:?}: {name}: {message}"),
        }
    }
}
