#![cfg(feature = "intl")]

use lumen::{bytecode::Tier, Completion, Engine};

#[test]
fn localized_numbers_and_ranges() {
    let source = r#"
        for (const [locale,options,n,text,types] of [
            ["ar",{},1234,"1,234","integer,group,integer"],
            ["ar-u-nu-arab",{},1234,"١٬٢٣٤","integer,group,integer"],
            ["ar-u-nu-arab",{"style":"percent"},0.5,"٥٠٪\u061c","integer,percentSign,literal"],
            ["ar-u-nu-arab",{"style":"currency","currency":"EUR","maximumFractionDigits":0},5,"\u200f٥\u00a0€","literal,integer,literal,currency"],
            ["ar-u-nu-arab",{"style":"currency","currency":"EUR","notation":"compact"},1000,"\u200f١\u00a0ألف\u00a0€","literal,integer,literal,compact,literal,currency"],
            ["ar",{"style":"unit","unit":"meter","notation":"compact"},1000,"1\u00a0ألف متر","integer,literal,compact,literal,unit"],
            ["ar-u-nu-arabext",{"notation":"scientific"},10000,"۱×۱۰^۴","integer,exponentSeparator,exponentInteger"],
            ["ckb",{"notation":"scientific"},10000,"١اس٤","integer,exponentSeparator,exponentInteger"],
            ["sv-u-nu-arab",{"notation":"scientific"},10000,"١×۱۰^٤","integer,exponentSeparator,exponentInteger"],
            ["en-u-nu-arab",{"notation":"scientific"},10000,"١اس٤","integer,exponentSeparator,exponentInteger"],
            ["en-u-nu-arab",{},0.5,"٠٫٥","integer,decimal,fraction"],
            ["de-u-nu-arab",{},0.5,"٠٫٥","integer,decimal,fraction"],
            ["bn-u-nu-beng",{},5,"৫","integer"],
            ["fa-u-nu-arabext",{},5,"۵","integer"],
            ["tr",{"style":"percent"},0.5,"%50","percentSign,integer"],
            ["eu",{"style":"percent"},0.5,"%\u00a050","percentSign,literal,integer"],
            ["fa",{"style":"percent"},0.5,"۵۰٪","integer,percentSign"],
            ["de",{"style":"percent","notation":"compact"},12345,"1,2\u00a0Mio. %","integer,decimal,fraction,literal,compact,literal,unit"],
            ["ar",{"notation":"scientific"},12345,"1.235E4","integer,decimal,fraction,exponentSeparator,exponentInteger"],
        ]) {
            const f = new Intl.NumberFormat(locale, options);
            const parts = f.formatToParts(n);
            if (f.format(n) !== text || parts.map(p => p.value).join("") !== text ||
                parts.map(p => p.type).join() !== types)
                throw Error(locale + " " + f.format(n) + " " + JSON.stringify(parts));
        }
        for (const [locale,end,text] of [
            ["ar-u-nu-arab",6,"٥–٦"],["bn",6,"৫–৬"],["fa",6,"۵–۶"],
            ["de",5,"≈5"],["fr",5,"≃5"],["ja",5,"約5"],["ja",6,"5～6"],["ko",6,"5~6"]
        ]) {
            const f = new Intl.NumberFormat(locale);
            if (f.formatRange(5,end) !== text ||
                f.formatRangeToParts(5,end).map(p=>p.value).join("") !== text) throw Error(locale);
        }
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
