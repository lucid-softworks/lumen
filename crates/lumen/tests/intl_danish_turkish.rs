#![cfg(feature = "intl")]
use lumen::{Completion, Engine};

#[test]
fn danish_and_turkish_plural_rules_and_units() {
    let script = r#"
      const result = [];
      for (const lang of ['da','tr']) {
        const ordinal = new Intl.PluralRules(lang, {type:'ordinal'});
        const cardinal = new Intl.PluralRules(lang, {minimumFractionDigits:1});
        result.push(ordinal.select(2), ordinal.resolvedOptions().pluralCategories.join(),
            cardinal.select(1), cardinal.select(1.5), cardinal.selectRange(0,1), cardinal.selectRange(1,1));
        const nf = new Intl.NumberFormat(lang, {style:'unit',unit:'meter',unitDisplay:'long',notation:'compact'});
        result.push(nf.format(2),nf.format(1000),nf.formatToParts(2000).map(p=>p.value).join(''));
      }
      result.join('|')
    "#;
    match Engine::new().eval(script, false).unwrap() {
        Completion::Value(v) => assert_eq!(v,"other|other|one|one|one|one|2 meter|1 t meter|2 t meter|other|other|one|other|one|other|2 metre|1 B metre|2 B metre"),
        Completion::Throw { name, message } => panic!("{name}: {message}"),
    }
}
