#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn collator_tailors_letters_and_digraphs() {
    let source = r#"
        function check(locale, words, expected, options) {
            const cmp = new Intl.Collator(locale,options).compare;
            const actual = words.split(" ").sort(cmp).join(" ");
            if (actual !== expected) throw Error(locale + " " + actual);
        }
        check("da","z ß s t ł l æ ø å","l ł s ß t z æ ø å");
        check("is","z ß s t ð d þ æ ö","d ð s ß t z þ æ ö");
        check("fi","z ß s t ŋ n å ä ö","n ŋ s ß t z å ä ö");
        check("et","s š z ž t ŧ u õ ä ö ü x","s š z ž t ŧ u õ ä ö ü x");
        check("lt","i į y ł ß z","i į y ł ß z");
        check("az","x h i ı q k ø","h x ı i k q ø");
        check("mt","h ħ hz i","h hz ħ i");
        check("cy","g ng h ł n","g ng h ł n");
        for (const l of ["cs","sk"]) check(l,"c ch d h i","c d h ch i");
        check("ku","s ß ş t i î ı","i î ı s ş ß t",{usage:"search"});
        check("fr-CA","coté côte","côte coté",{sensitivity:"accent"});
        check("fr-CA","đ ð","ð đ",{sensitivity:"accent"});
        check("en","ä å","å ä");
        if (new Intl.Collator("en",{sensitivity:"case"}).compare("Ł","l·") !== 1 ||
            new Intl.Collator("en").compare("ŀ","l·") !== 0) throw Error("middle dot");
        for (const l of ["da","nb","nn","no","fo","kl"]) check(l,"å ø æ z","z æ ø å");
        // Keep Extended-B letters distinct from tailored letters and digraphs.
        check("cy","ǥ ng g h","g ng ǥ h");
        for (const l of ["da","is"]) check(l,"æ ŉ ƿ z","z ƿ ŉ æ");
        check("fi","å ŉ ƿ z","z ƿ ŉ å");
        check("se","ø ŉ ƿ z","z ƿ ŉ ø");
        check("smn","ŉ ƿ þ ö æ z","z æ ö þ ƿ ŉ");
        check("haw","b u a e i o","a e i o u b");
        check("tk","k ž j","j ž k");
        check("ee","i x h","h x i");
        check("af","o ŉ n","n ŉ o");
        check("tr","i ı h","h ı i");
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
