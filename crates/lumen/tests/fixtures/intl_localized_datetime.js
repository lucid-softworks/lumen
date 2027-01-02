// Oracle values checked against Node 22.24.0 (ICU 78.3, CLDR 48).
// The spaces follow Node.js 26.15.1, whose dates have no narrow no-break spaces.
function eq(actual, expected, context) {
  const left = JSON.stringify(actual);
  const right = JSON.stringify(expected);
  if (left !== right) throw Error(context + ": got " + left + ", expected " + right);
}
const t = Date.UTC(2022, 2, 5, 15, 4);
const date = new Date(t);
const dtf = (locale, opts) => new Intl.DateTimeFormat(locale, { timeZone: "UTC", ...opts });
const describe = (f, options = t) => f.formatToParts(options).map(p => [p.type, p.value]);
const ym = (month, era, year = "numeric") => ({ month, year, era });

const languages = [
  // Locale, localized default, [short, medium, long, full], month name
  ["ka", "5.3.2022", ["05.03.22", "5 მარ. 2022", "5 მარტი, 2022", "შაბათი, 05 მარტი, 2022"], "მარტი"],
  ["uz", "05/03/2022", ["05/03/22", "5-mar, 2022", "5-mart, 2022", "shanba, 5-mart, 2022"], "Mart"],
  ["uz-Cyrl", "05/03/2022", ["05/03/22", "5 мар, 2022", "5 март, 2022", "шанба, 05 март, 2022"], "март"],
  ["am", "5/3/2022", ["05/03/2022", "5 ማርች 2022", "5 ማርች 2022", "ቅዳሜ 5 ማርች 2022"], "ማርች"],
  ["sq", "5.3.2022", ["5.3.22", "5 mar 2022", "5 mars 2022", "e shtunë, 5 mars 2022"], "mars"],
  ["ca", "5/3/2022", ["5/3/22", "5 de març 2022", "5 de març del 2022", "dissabte, 5 de març del 2022"], "març"],
];

for (const [locale, fallback, styles, standalone] of languages) {
  eq(dtf(locale).resolvedOptions().locale, locale, locale + " resolved locale");
  eq(dtf(["qaa", locale]).resolvedOptions().locale, locale, locale + " requested fallback");
  eq(Intl.DateTimeFormat.supportedLocalesOf(["qaa", locale], { localeMatcher: "lookup" }),
    [locale], locale + " supported locale");
  eq(Intl.NumberFormat.supportedLocalesOf([locale]), [], locale + " is only newly supported for dates");
  eq(dtf(locale).format(t), fallback, locale + " numeric default");
  eq(date.toLocaleDateString(locale, { timeZone: "UTC" }), fallback, locale + " date method");
  eq(dtf(locale, { month: "long" }).format(t), standalone, locale + " stand-alone month");
  for (const [i, style] of ["short", "medium", "long", "full"].entries()) {
    const f = dtf(locale, { dateStyle: style });
    eq(f.format(t), styles[i], locale + " dateStyle " + style);
    eq(f.formatToParts(t).map(p => p.value).join(""), styles[i], locale + " date style parts " + style);
    eq(f.formatRange(t,t), styles[i], locale + " equal range " + style);
  }
}

const namedYearCases = [
  ["ka", "long", undefined, "მარტი, 2022"], ["ka", "short", undefined, "მარ. 2022"],
  ["uz", "long", undefined, "mart, 2022"], ["uz", "short", "short", "mar, milodiy 2022"],
  ["uz-Cyrl", "long", undefined, "март, 2022"],
  ["am", "long", undefined, "ማርች 2022"], ["am", "narrow", "long", "ማ 2022 ዓመተ ምሕረት"],
  ["sq", "long", undefined, "mars 2022"], ["sq", "short", "short", "mar 2022 mb.K."],
  ["ca", "long", undefined, "març del 2022"], ["ca", "narrow", undefined, "MÇ del 2022"],
  ["es", "long", undefined, "marzo de 2022"], ["es", "short", undefined, "mar 2022"],
  ["es-MX", "long", "short", "marzo de 2022 d.C."],
  ["pt", "long", undefined, "março de 2022"], ["pt-BR", "short", undefined, "mar. de 2022"],
  ["pt-PT", "short", undefined, "03/2022"], ["pt-PT", "narrow", undefined, "03/2022"],
  ["pt-PT", "short", "short", "mar. de 2022 d.C."],
  ["ru", "long", undefined, "март 2022 г."], ["ru", "short", undefined, "март 2022 г."],
  ["ku", "long", undefined, "adara 2022an"], ["ku", "short", undefined, "adr, 2022"],
  ["ku", "short", "short", "PM adr 2022"], ["ku", "long", "long", "Piştî Mîladê adar 2022"],
  ["ckb", "long", undefined, "٢٠٢٢ ئازار"], ["ckb", "short", undefined, "ئازاری ٢٠٢٢"],
  ["ckb", "short", "short", "زایینی ٢٠٢٢ ئازار"], ["ckb", "narrow", undefined, "ئی ٢٠٢٢"],
];

for (const [locale, month, era, expected] of namedYearCases) {
  const f = dtf(locale, ym(month, era));
  eq(f.format(t), expected, locale + " " + month + " " + era);
  eq(f.formatRange(t, t), expected, locale + " equal range " + month + " " + era);
}

eq(dtf("pt-PT", ym("short", undefined, "2-digit")).format(t), "03/22", "numeric month and short year");
eq(dtf("pt-PT", ym("short")).resolvedOptions().month, "2-digit", "resolved numeric month");
eq(dtf("pt-PT", ym("short", "short")).resolvedOptions().month, "short", "era keeps named month");

// ISO8601 does not use pt-PT's Gregorian numeric skeleton. Node 22.24.0
// and 24.18.1 leave abbreviated ISO month text empty (ICU); 24.22.3
// renders the abbreviated name. All three agree on the narrow name.
for (const [month, year, text, parts] of [
  ["short", "2-digit", "22 mar.", [["year","22"],["literal"," "],["month","mar."]]],
  ["narrow", "numeric", "2022 M", [["year","2022"],["literal"," "],["month","M"]]],
]) {
  for (const [locale, options] of [
    ["pt-PT", { calendar: "iso8601" }],
    ["pt-PT-u-ca-iso8601", {}],
  ]) {
    const f = dtf(locale, { ...options, month, year });
    eq(f.resolvedOptions().month, month, "ISO8601 resolved month " + month);
    eq(f.format(t), text, "ISO8601 year-first named month " + month);
    eq(describe(f), parts, "ISO8601 year-first month parts " + month);
    eq(f.formatRange(t,t), text, "ISO8601 equal range " + month);
  }
}

eq(describe(dtf("ca", { dateStyle: "long" })), [
  ["day","5"], ["literal"," "], ["month","de març"], ["literal"," del "], ["year","2022"]
], "Catalan date formatting context");
const april = Date.UTC(2022, 3, 5);
eq(describe(dtf("ca", { dateStyle: "long" }), april), [
  ["day","5"], ["literal"," "], ["month","d’abril"], ["literal"," del "], ["year","2022"]
], "Catalan preposition elision");
eq(describe(dtf("ca", ym("long")), april), [
  ["month","abril"], ["literal"," del "], ["year","2022"]
], "Catalan month/year stand-alone context");
eq(describe(dtf("ru", ym("short"))), [
  ["month","март"], ["literal"," "], ["year","2022"], ["literal"," г."]
], "Russian stand-alone month and year");
eq(describe(dtf("ku", ym("long"))), [
  ["month","adar"], ["literal","a "], ["year","2022"], ["literal","an"]
], "Kurdish affixes as literals");
eq(describe(dtf("ckb", ym("short"))), [
  ["month","ئازار"], ["literal","ی "], ["year","٢٠٢٢"]
], "Central Kurdish year digits and morphology");
eq(describe(dtf("pt-PT", ym("short"))), [
  ["month","03"], ["literal","/"], ["year","2022"]
], "Portuguese numeric skeleton type");

const earlier = new Date(0);
earlier.setUTCFullYear(-42, 2, 5);
eq(dtf("ca", ym("long", "short")).format(earlier), "març del 43 aC", "Catalan prior era");
eq(dtf("ku", ym("short", "short")).format(earlier), "BM adr 43", "Kurdish prior era");
eq(dtf("ckb-u-nu-latn", ym("long")).format(t), "2022 ئازار", "numbering system override");

// Distinct month/year endpoints use interval morphology, not the single-date affixes.
// Node 24.18.1 and 26.15.0 agree on these cases.
for (const [locale, month, era, startMonth, endMonth, expected, yearLiteral] of [
  ["ku", "long", undefined, "adar", "nîsan", "adar\u2009–\u2009nîsan 2022", " "],
  ["ku", "short", undefined, "adr", "nsn", "adr\u2009–\u2009nsn 2022", " "],
  ["ku", "narrow", undefined, "A", "N", "A\u2009–\u2009N 2022", " "],
  ["pt", "long", "short", "março", "abril", "março\u2009–\u2009abril 2022 d.C.", " "],
  ["pt-PT", "short", "short", "mar.", "abr.", "mar.\u2009–\u2009abr. 2022 d.C.", " "],
  ["pt", "long", undefined, "março", "abril", "março\u2009–\u2009abril de 2022", " de "],
]) {
  const f = dtf(locale, ym(month, era));
  const parts = [
    ["month", startMonth, "startRange"], ["literal", "\u2009–\u2009", "shared"],
    ["month", endMonth, "endRange"], ["literal", yearLiteral, "shared"],
    ["year", "2022", "shared"]
  ];
  if (era !== undefined) parts.push(["literal", " ", "shared"], ["era", "d.C.", "shared"]);
  eq(f.formatRange(t, april), expected, locale + " month/year interval");
  eq(f.formatRangeToParts(t, april).map(p => [p.type, p.value, p.source]), parts,
    locale + " month/year interval parts");
  eq(f.formatRange(t, Date.UTC(2022, 2, 20)), f.format(t), locale + " collapsed month/year");
  eq(f.formatRangeToParts(t, Date.UTC(2022, 2, 20)).map(p => [p.type, p.value, p.source]),
    f.formatToParts(t).map(p => [p.type, p.value, "shared"]), locale + " collapsed parts");
}
eq(dtf("ku", ym("long")).formatRange(t, Date.UTC(2023, 3, 5)),
  "adar 2022\u2009–\u2009nîsan 2023", "Kurdish different years");
const kuClock = dtf("ku", { ...ym("long"), hour: "numeric" });
const kuClockParts = kuClock.formatRangeToParts(t, Date.UTC(2022, 3, 5, 16));
for (const [source, month] of [["startRange", "adar"], ["endRange", "nîsan"]]) {
  const datePhrase = kuClockParts.filter(p => p.source === source).slice(0, 4);
  eq(datePhrase.map(p => [p.type, p.value]), [
    ["month", month], ["literal", "a "], ["year", "2022"], ["literal", "an"]
  ], "Kurdish date/time interval keeps date phrase");
}


const ckbRange = dtf("ckb", ym("long"));
const end = Date.UTC(2023, 2, 5);
eq(ckbRange.formatRange(t, end), "٢٠٢٢ ئازار\u2009–\u2009٢٠٢٣ ئازار", "distinct Kurdish range digits");
eq(ckbRange.formatRangeToParts(t, end).map(p => [p.type, p.value, p.source]), [
  ["year","٢٠٢٢","startRange"], ["literal"," ","startRange"], ["month","ئازار","startRange"],
  ["literal","\u2009–\u2009","shared"],
  ["year","٢٠٢٣","endRange"], ["literal"," ","endRange"], ["month","ئازار","endRange"]
], "distinct Kurdish range parts");
eq(ckbRange.formatRangeToParts(t, t).map(p => p.source), ["shared","shared","shared"], "equal range sources");

const components = [
  ["ka", { weekday: "long", month: "long" }, "მარტი შაბათი"],
  ["ka", { weekday: "long", month: "long", day: "numeric", year: "numeric" }, "შაბათი, 5 მარტი, 2022"],
  ["uz", { weekday: "short", day: "numeric" }, "5, Shan"],
  ["uz-Cyrl", { weekday: "long", month: "long", day: "numeric", year: "numeric" }, "шанба, 5 март, 2022"],
  ["am", { month: "long", day: "numeric", year: "numeric" }, "5 ማርች 2022"],
  ["am", { month: "long", day: "numeric", year: "numeric", weekday: "long" }, "ቅዳሜ 5 ማርች 2022"],
  ["sq", { weekday: "short", day: "numeric" }, "sht, 5"],
  ["ca", { weekday: "narrow", month: "long", day: "numeric", year: "numeric" }, "ds., 5 de març del 2022"],
  ["ca", { year: "numeric", day: "numeric" }, "2022 (dia: 5)"],
];
for (const [locale, options, expected] of components) {
  eq(dtf(locale, options).format(t), expected, locale + " components " + JSON.stringify(options));
}

for (const [locale, short, long] of [
  ["ka", "05.03.22, 15:04", "5 მარტი, 2022, 15:04"],
  ["uz", "05/03/22, 15:04", "5-mart, 2022, 15:04"],
  ["uz-Cyrl", "05/03/22 15:04", "5 март, 2022 15:04"],
  ["am", "05/03/2022 3:04 ከሰዓት", "5 ማርች 2022 3:04 ከሰዓት"],
  ["sq", "5.3.22, 3:04 m.d.", "5 mars 2022 në 3:04 m.d."],
  ["ca", "5/3/22 15:04", "5 de març del 2022, a les 15:04"],
]) {
  eq(dtf(locale, { dateStyle: "short", timeStyle: "short" }).format(t), short, locale + " short date and time");
  eq(dtf(locale, { dateStyle: "long", timeStyle: "short" }).format(t), long, locale + " long date and time");
}
eq(dtf("am", { hour: "numeric", minute: "numeric" }).format(t), "ከሰዓት 3:04", "Amharic period precedes clock in explicit components");
eq(dtf("ca", { timeStyle: "short", hour12: true }).format(t), "3:04 p. m.", "Catalan localized hourly period");
eq(describe(dtf("ca", { timeStyle: "short", hour12: true })), [
  ["hour","3"], ["literal",":"], ["minute","04"], ["literal"," "], ["dayPeriod","p. m."]
], "Catalan parts use ordinary spaces");
eq(dtf("am", { hour: "numeric", minute: "numeric", hour12: false }).format(t), "15:04", "Amharic hour-cycle override");
eq(dtf("sq", { timeStyle: "short" }).resolvedOptions().hourCycle, "h12", "Albanian hour-cycle default");

// PlainTime retains the timeStyle pattern after removing date and zone fields.
if (typeof Temporal !== "undefined") {
  const plainTime = Temporal.PlainTime.from("15:04:00");
  for (const style of ["short", "medium", "long", "full"]) {
    const f = dtf("am", { timeStyle: style });
    const clock = style === "short" ? "3:04" : "3:04:00";
    const expected = clock + " ከሰዓት";
    const parts = [["hour", "3"], ["literal", ":"], ["minute", "04"]];
    if (style !== "short") parts.push(["literal", ":"], ["second", "00"]);
    parts.push(["literal", " "], ["dayPeriod", "ከሰዓት"]);
    eq(f.format(plainTime), expected, "Amharic PlainTime " + style);
    eq(describe(f, plainTime), parts, "Amharic PlainTime parts " + style);
    eq(f.formatRange(plainTime, plainTime), expected, "Amharic PlainTime equal range " + style);
    eq(plainTime.toLocaleString("am", { timeStyle: style }), expected, "Amharic PlainTime method " + style);
  }
  eq(dtf("am", { timeStyle: "medium", hour12: false }).format(plainTime), "15:04:00", "PlainTime 24-hour override");
  eq(plainTime.toLocaleString("am"), "ከሰዓት 3:04:00", "PlainTime default layout unchanged");
  const earlyTime = Temporal.PlainTime.from("03:04:05");
  eq(dtf("ka", { timeStyle: "short", hour12: true }).format(earlyTime), "3:04 AM", "PlainTime Georgian hour width");
  for (const style of ["long", "full"]) {
    eq(dtf("uz", { timeStyle: style }).format(earlyTime), "03:04:05", "PlainTime Uzbek hour width " + style);
  }
}
// Explicit components use the explicit-field layout, not the timeStyle pattern.
eq(dtf("am", { hour: "numeric", minute: "numeric" }).format(t), "ከሰዓት 3:04", "Amharic Date explicit-field control");

const dst = dtf("ca", { dateStyle: "long", timeStyle: "short", timeZone: "America/New_York" });
eq(dst.format(Date.UTC(2024,2,10,6,59)), "10 de març del 2024, a les 1:59", "localized wall time before DST");
eq(dst.format(Date.UTC(2024,2,10,7,0)), "10 de març del 2024, a les 3:00", "localized wall time after DST");
eq(dtf("ka-u-nu-arab", { dateStyle: "full" }).format(t), "შაბათი, ٠٥ მარტი, ٢٠٢٢", "script-independent numbering");
// ISO presets are not Gregorian presets: check width, zone punctuation and parts.
const isoTime = Date.UTC(2022, 2, 5, 3, 4, 5);
for (const [locale, timeStyle, hour12, expected, parts] of [
  ["am","short",false,"03:04",[["hour","03"],["literal",":"],["minute","04"]]],
  ["am","short",true,"03:04 ጥዋት",[["hour","03"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","ጥዋት"]]],
  ["am","medium",false,"03:04:05",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"]]],
  ["am","medium",true,"03:04:05 ጥዋት",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","ጥዋት"]]],
  ["am","long",false,"03:04:05 UTC",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["timeZoneName","UTC"]]],
  ["am","long",true,"03:04:05 ጥዋት UTC",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","ጥዋት"],["literal"," "],["timeZoneName","UTC"]]],
  ["am","full",false,"03:04:05 የተቀነባበረ ሁለገብ ሰዓት",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["timeZoneName","የተቀነባበረ ሁለገብ ሰዓት"]]],
  ["am","full",true,"03:04:05 ጥዋት የተቀነባበረ ሁለገብ ሰዓት",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","ጥዋት"],["literal"," "],["timeZoneName","የተቀነባበረ ሁለገብ ሰዓት"]]],
  ["ca","short",false,"03:04",[["hour","03"],["literal",":"],["minute","04"]]],
  ["ca","short",true,"03:04 a. m.",[["hour","03"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","a. m."]]],
  ["ca","medium",false,"03:04:05",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"]]],
  ["ca","medium",true,"03:04:05 a. m.",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","a. m."]]],
  ["ca","long",false,"03:04:05 UTC",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["timeZoneName","UTC"]]],
  ["ca","long",true,"03:04:05 a. m. UTC",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","a. m."],["literal"," "],["timeZoneName","UTC"]]],
  ["ca","full",false,"03:04:05 Temps universal coordinat",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["timeZoneName","Temps universal coordinat"]]],
  ["ca","full",true,"03:04:05 a. m. Temps universal coordinat",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","a. m."],["literal"," "],["timeZoneName","Temps universal coordinat"]]],
  ["ka","short",false,"03:04",[["hour","03"],["literal",":"],["minute","04"]]],
  ["ka","short",true,"03:04 AM",[["hour","03"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","AM"]]],
  ["ka","medium",false,"03:04:05",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"]]],
  ["ka","medium",true,"03:04:05 AM",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","AM"]]],
  ["ka","long",false,"03:04:05 UTC",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["timeZoneName","UTC"]]],
  ["ka","long",true,"03:04:05 AM UTC",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","AM"],["literal"," "],["timeZoneName","UTC"]]],
  ["ka","full",false,"03:04:05 მსოფლიო კოორდინირებული დრო",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["timeZoneName","მსოფლიო კოორდინირებული დრო"]]],
  ["ka","full",true,"03:04:05 AM მსოფლიო კოორდინირებული დრო",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","AM"],["literal"," "],["timeZoneName","მსოფლიო კოორდინირებული დრო"]]],
  ["sq","short",false,"03:04",[["hour","03"],["literal",":"],["minute","04"]]],
  ["sq","short",true,"03:04 p.d.",[["hour","03"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","p.d."]]],
  ["sq","medium",false,"03:04:05",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"]]],
  ["sq","medium",true,"03:04:05 p.d.",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","p.d."]]],
  ["sq","long",false,"03:04:05 UTC",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["timeZoneName","UTC"]]],
  ["sq","long",true,"03:04:05 p.d. UTC",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","p.d."],["literal"," "],["timeZoneName","UTC"]]],
  ["sq","full",false,"03:04:05 Ora universale e koordinuar",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["timeZoneName","Ora universale e koordinuar"]]],
  ["sq","full",true,"03:04:05 p.d. Ora universale e koordinuar",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","p.d."],["literal"," "],["timeZoneName","Ora universale e koordinuar"]]],
  ["uz","short",false,"03:04",[["hour","03"],["literal",":"],["minute","04"]]],
  ["uz","short",true,"03:04 TO",[["hour","03"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","TO"]]],
  ["uz","medium",false,"03:04:05",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"]]],
  ["uz","medium",true,"03:04:05 TO",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","TO"]]],
  ["uz","long",false,"03:04:05 UTC",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["timeZoneName","UTC"]]],
  ["uz","long",true,"03:04:05 TO UTC",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","TO"],["literal"," "],["timeZoneName","UTC"]]],
  ["uz","full",false,"03:04:05 Koordinatali universal vaqt",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["timeZoneName","Koordinatali universal vaqt"]]],
  ["uz","full",true,"03:04:05 TO Koordinatali universal vaqt",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","TO"],["literal"," "],["timeZoneName","Koordinatali universal vaqt"]]],
  ["uz-Cyrl","short",false,"03:04",[["hour","03"],["literal",":"],["minute","04"]]],
  ["uz-Cyrl","short",true,"03:04 ТО",[["hour","03"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","ТО"]]],
  ["uz-Cyrl","medium",false,"03:04:05",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"]]],
  ["uz-Cyrl","medium",true,"03:04:05 ТО",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","ТО"]]],
  ["uz-Cyrl","long",false,"03:04:05 UTC",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["timeZoneName","UTC"]]],
  ["uz-Cyrl","long",true,"03:04:05 ТО UTC",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","ТО"],["literal"," "],["timeZoneName","UTC"]]],
  ["uz-Cyrl","full",false,"03:04:05 GMT+00:00",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["timeZoneName","GMT+00:00"]]],
  ["uz-Cyrl","full",true,"03:04:05 ТО GMT+00:00",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","ТО"],["literal"," "],["timeZoneName","GMT+00:00"]]],
]) {
  for (const f of [
    dtf(locale, { calendar: "iso8601", timeStyle, hour12 }),
    dtf(locale + "-u-ca-iso8601", { timeStyle, hour12 }),
  ]) {
    eq(f.format(isoTime), expected, locale + " ISO style " + timeStyle + " " + hour12);
    eq(describe(f, isoTime), parts, locale + " ISO parts " + timeStyle + " " + hour12);
    eq(f.formatRange(isoTime, isoTime), expected, locale + " ISO equal range " + timeStyle);
  }
}

// Non-Gregorian clock layouts (Node 24.24.0, ICU 78.3); group identical calendar rows.
for (const [locale, timeStyle, hour12, calendars, expected, parts] of [
  ["am","short",false,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04",[["hour","03"],["literal",":"],["minute","04"]]],
  ["am","short",true,["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04 ጥዋት",[["hour","3"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","ጥዋት"]]],
  ["am","short",true,["chinese","dangi"],"03:04 ጥዋት",[["hour","03"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","ጥዋት"]]],
  ["am","medium",false,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04:05",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"]]],
  ["am","medium",true,["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04:05 ጥዋት",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","ጥዋት"]]],
  ["am","medium",true,["chinese","dangi"],"03:04:05 ጥዋት",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","ጥዋት"]]],
  ["am","long",false,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04:05 UTC",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["timeZoneName","UTC"]]],
  ["am","long",true,["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04:05 ጥዋት UTC",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","ጥዋት"],["literal"," "],["timeZoneName","UTC"]]],
  ["am","long",true,["chinese","dangi"],"03:04:05 ጥዋት UTC",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","ጥዋት"],["literal"," "],["timeZoneName","UTC"]]],
  ["am","full",false,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04:05 የተቀነባበረ ሁለገብ ሰዓት",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["timeZoneName","የተቀነባበረ ሁለገብ ሰዓት"]]],
  ["am","full",true,["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04:05 ጥዋት የተቀነባበረ ሁለገብ ሰዓት",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","ጥዋት"],["literal"," "],["timeZoneName","የተቀነባበረ ሁለገብ ሰዓት"]]],
  ["am","full",true,["chinese","dangi"],"03:04:05 ጥዋት የተቀነባበረ ሁለገብ ሰዓት",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","ጥዋት"],["literal"," "],["timeZoneName","የተቀነባበረ ሁለገብ ሰዓት"]]],
  ["ca","short",false,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04",[["hour","3"],["literal",":"],["minute","04"]]],
  ["ca","short",true,["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04 a. m.",[["hour","3"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","a. m."]]],
  ["ca","short",true,["chinese","dangi"],"3:04 a. m.",[["hour","3"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","a. m."]]],
  ["ca","medium",false,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04:05",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"]]],
  ["ca","medium",true,["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04:05 a. m.",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","a. m."]]],
  ["ca","medium",true,["chinese","dangi"],"3:04:05 a. m.",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","a. m."]]],
  ["ca","long",false,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04:05 UTC",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["timeZoneName","UTC"]]],
  ["ca","long",true,["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04:05 a. m. UTC",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","a. m."],["literal"," "],["timeZoneName","UTC"]]],
  ["ca","long",true,["chinese","dangi"],"3:04:05 a. m. UTC",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","a. m."],["literal"," "],["timeZoneName","UTC"]]],
  ["ca","full",false,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04:05 (Temps universal coordinat)",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," ("],["timeZoneName","Temps universal coordinat"],["literal",")"]]],
  ["ca","full",true,["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04:05 a. m. Temps universal coordinat",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","a. m."],["literal"," "],["timeZoneName","Temps universal coordinat"]]],
  ["ca","full",true,["chinese","dangi"],"3:04:05 a. m. Temps universal coordinat",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","a. m."],["literal"," "],["timeZoneName","Temps universal coordinat"]]],
  ["ka","short",false,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04",[["hour","03"],["literal",":"],["minute","04"]]],
  ["ka","short",true,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04 AM",[["hour","03"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","AM"]]],
  ["ka","medium",false,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04:05",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"]]],
  ["ka","medium",true,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04:05 AM",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","AM"]]],
  ["ka","long",false,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04:05 UTC",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["timeZoneName","UTC"]]],
  ["ka","long",true,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04:05 AM UTC",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","AM"],["literal"," "],["timeZoneName","UTC"]]],
  ["ka","full",false,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04:05 მსოფლიო კოორდინირებული დრო",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["timeZoneName","მსოფლიო კოორდინირებული დრო"]]],
  ["ka","full",true,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04:05 AM მსოფლიო კოორდინირებული დრო",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","AM"],["literal"," "],["timeZoneName","მსოფლიო კოორდინირებული დრო"]]],
  ["sq","short",false,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04",[["hour","03"],["literal",":"],["minute","04"]]],
  ["sq","short",true,["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04 p.d.",[["hour","3"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","p.d."]]],
  ["sq","short",true,["chinese","dangi"],"03:04 p.d.",[["hour","03"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","p.d."]]],
  ["sq","medium",false,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04:05",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"]]],
  ["sq","medium",true,["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04:05 p.d.",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","p.d."]]],
  ["sq","medium",true,["chinese","dangi"],"03:04:05 p.d.",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","p.d."]]],
  ["sq","long",false,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04:05 UTC",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["timeZoneName","UTC"]]],
  ["sq","long",true,["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04:05 p.d., UTC",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","p.d."],["literal",", "],["timeZoneName","UTC"]]],
  ["sq","long",true,["chinese","dangi"],"03:04:05 p.d. UTC",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","p.d."],["literal"," "],["timeZoneName","UTC"]]],
  ["sq","full",false,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04:05 Ora universale e koordinuar",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["timeZoneName","Ora universale e koordinuar"]]],
  ["sq","full",true,["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04:05 p.d., Ora universale e koordinuar",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","p.d."],["literal",", "],["timeZoneName","Ora universale e koordinuar"]]],
  ["sq","full",true,["chinese","dangi"],"03:04:05 p.d. Ora universale e koordinuar",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","p.d."],["literal"," "],["timeZoneName","Ora universale e koordinuar"]]],
  ["uz","short",false,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04",[["hour","03"],["literal",":"],["minute","04"]]],
  ["uz","short",true,["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04 (TO)",[["hour","03"],["literal",":"],["minute","04"],["literal"," ("],["dayPeriod","TO"],["literal",")"]]],
  ["uz","short",true,["chinese","dangi"],"03:04 TO",[["hour","03"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","TO"]]],
  ["uz","medium",false,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04:05",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"]]],
  ["uz","medium",true,["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04:05 (TO)",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," ("],["dayPeriod","TO"],["literal",")"]]],
  ["uz","medium",true,["chinese","dangi"],"03:04:05 TO",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","TO"]]],
  ["uz","long",false,["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04:05 (UTC)",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," ("],["timeZoneName","UTC"],["literal",")"]]],
  ["uz","long",false,["chinese","dangi"],"03:04:05 UTC",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["timeZoneName","UTC"]]],
  ["uz","long",true,["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04:05 (TO) UTC",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," ("],["dayPeriod","TO"],["literal",") "],["timeZoneName","UTC"]]],
  ["uz","long",true,["chinese","dangi"],"03:04:05 TO UTC",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","TO"],["literal"," "],["timeZoneName","UTC"]]],
  ["uz","full",false,["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04:05 (Koordinatali universal vaqt)",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," ("],["timeZoneName","Koordinatali universal vaqt"],["literal",")"]]],
  ["uz","full",false,["chinese","dangi"],"03:04:05 Koordinatali universal vaqt",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["timeZoneName","Koordinatali universal vaqt"]]],
  ["uz","full",true,["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04:05 (TO) Koordinatali universal vaqt",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," ("],["dayPeriod","TO"],["literal",") "],["timeZoneName","Koordinatali universal vaqt"]]],
  ["uz","full",true,["chinese","dangi"],"03:04:05 TO Koordinatali universal vaqt",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","TO"],["literal"," "],["timeZoneName","Koordinatali universal vaqt"]]],
  ["uz-Cyrl","short",false,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04",[["hour","03"],["literal",":"],["minute","04"]]],
  ["uz-Cyrl","short",true,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04 ТО",[["hour","03"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","ТО"]]],
  ["uz-Cyrl","medium",false,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04:05",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"]]],
  ["uz-Cyrl","medium",true,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04:05 ТО",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","ТО"]]],
  ["uz-Cyrl","long",false,["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04:05 (UTC)",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," ("],["timeZoneName","UTC"],["literal",")"]]],
  ["uz-Cyrl","long",false,["chinese","dangi"],"03:04:05 UTC",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["timeZoneName","UTC"]]],
  ["uz-Cyrl","long",true,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04:05 ТО UTC",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","ТО"],["literal"," "],["timeZoneName","UTC"]]],
  ["uz-Cyrl","full",false,["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04:05 (GMT+00:00)",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," ("],["timeZoneName","GMT+00:00"],["literal",")"]]],
  ["uz-Cyrl","full",false,["chinese","dangi"],"03:04:05 GMT+00:00",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["timeZoneName","GMT+00:00"]]],
  ["uz-Cyrl","full",true,["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04:05 ТО GMT+00:00",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","ТО"],["literal"," "],["timeZoneName","GMT+00:00"]]],
]) {
  for (const calendar of calendars) {
    const f = dtf(locale, { calendar, timeStyle, hour12 });
    const context = locale + " " + calendar + " " + timeStyle + " " + hour12;
    eq(f.format(isoTime), expected, context);
    eq(describe(f, isoTime), parts, context + " parts");
  }
}

// Calendar-specific explicit clock components (Node 24.18.1).
for (const [locale, hour12, fields, calendars, expected, parts] of [
  ["am",false,{"hour":"numeric"},["buddhist","coptic","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3",[["hour","3"]]],
  ["am",false,{"hour":"numeric"},["chinese","dangi","iso8601"],"03",[["hour","03"]]],
  ["am",false,{"hour":"numeric","minute":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"03:04",[["hour","03"],["literal",":"],["minute","04"]]],
  ["am",false,{"hour":"numeric","minute":"numeric","second":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"03:04:05",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"]]],
  ["am",false,{"hour":"2-digit","minute":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"03:04",[["hour","03"],["literal",":"],["minute","04"]]],
  ["am",true,{"hour":"numeric"},["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"3 ጥዋት",[["hour","3"],["literal"," "],["dayPeriod","ጥዋት"]]],
  ["am",true,{"hour":"numeric"},["chinese","dangi"],"3 ጥዋት",[["hour","3"],["literal"," "],["dayPeriod","ጥዋት"]]],
  ["am",true,{"hour":"numeric"},["gregory"],"ጥዋት 3",[["dayPeriod","ጥዋት"],["literal"," "],["hour","3"]]],
  ["am",true,{"hour":"numeric","minute":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04 ጥዋት",[["hour","3"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","ጥዋት"]]],
  ["am",true,{"hour":"numeric","minute":"numeric"},["gregory"],"ጥዋት 3:04",[["dayPeriod","ጥዋት"],["literal"," "],["hour","3"],["literal",":"],["minute","04"]]],
  ["am",true,{"hour":"numeric","minute":"numeric"},["iso8601"],"3:04 ጥዋት",[["hour","3"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","ጥዋት"]]],
  ["am",true,{"hour":"numeric","minute":"numeric","second":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04:05 ጥዋት",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","ጥዋት"]]],
  ["am",true,{"hour":"numeric","minute":"numeric","second":"numeric"},["gregory"],"ጥዋት 3:04:05",[["dayPeriod","ጥዋት"],["literal"," "],["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"]]],
  ["am",true,{"hour":"numeric","minute":"numeric","second":"numeric"},["iso8601"],"3:04:05 ጥዋት",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","ጥዋት"]]],
  ["am",true,{"hour":"2-digit","minute":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04 ጥዋት",[["hour","03"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","ጥዋት"]]],
  ["am",true,{"hour":"2-digit","minute":"numeric"},["gregory"],"ጥዋት 03:04",[["dayPeriod","ጥዋት"],["literal"," "],["hour","03"],["literal",":"],["minute","04"]]],
  ["am",true,{"hour":"2-digit","minute":"numeric"},["iso8601"],"03:04 ጥዋት",[["hour","03"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","ጥዋት"]]],
  ["ca",false,{"hour":"numeric"},["buddhist","coptic","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3",[["hour","3"]]],
  ["ca",false,{"hour":"numeric"},["chinese","dangi","iso8601"],"03",[["hour","03"]]],
  ["ca",false,{"hour":"numeric","minute":"numeric"},["buddhist","coptic","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04",[["hour","3"],["literal",":"],["minute","04"]]],
  ["ca",false,{"hour":"numeric","minute":"numeric"},["chinese","dangi","iso8601"],"03:04",[["hour","03"],["literal",":"],["minute","04"]]],
  ["ca",false,{"hour":"numeric","minute":"numeric","second":"numeric"},["buddhist","coptic","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04:05",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"]]],
  ["ca",false,{"hour":"numeric","minute":"numeric","second":"numeric"},["chinese","dangi","iso8601"],"03:04:05",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"]]],
  ["ca",false,{"hour":"2-digit","minute":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"03:04",[["hour","03"],["literal",":"],["minute","04"]]],
  ["ca",true,{"hour":"numeric"},["buddhist","coptic","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"3 a. m.",[["hour","3"],["literal"," "],["dayPeriod","a. m."]]],
  ["ca",true,{"hour":"numeric"},["chinese","dangi"],"3 a. m.",[["hour","3"],["literal"," "],["dayPeriod","a. m."]]],
  ["ca",true,{"hour":"numeric","minute":"numeric"},["buddhist","coptic","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"3:04 a. m.",[["hour","3"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","a. m."]]],
  ["ca",true,{"hour":"numeric","minute":"numeric"},["chinese","dangi"],"3:04 a. m.",[["hour","3"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","a. m."]]],
  ["ca",true,{"hour":"numeric","minute":"numeric","second":"numeric"},["buddhist","coptic","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"3:04:05 a. m.",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","a. m."]]],
  ["ca",true,{"hour":"numeric","minute":"numeric","second":"numeric"},["chinese","dangi"],"3:04:05 a. m.",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","a. m."]]],
  ["ca",true,{"hour":"2-digit","minute":"numeric"},["buddhist","coptic","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"03:04 a. m.",[["hour","03"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","a. m."]]],
  ["ca",true,{"hour":"2-digit","minute":"numeric"},["chinese","dangi"],"03:04 a. m.",[["hour","03"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","a. m."]]],
  ["ka",false,{"hour":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"03",[["hour","03"]]],
  ["ka",false,{"hour":"numeric","minute":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"03:04",[["hour","03"],["literal",":"],["minute","04"]]],
  ["ka",false,{"hour":"numeric","minute":"numeric","second":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"03:04:05",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"]]],
  ["ka",false,{"hour":"2-digit","minute":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"03:04",[["hour","03"],["literal",":"],["minute","04"]]],
  ["ka",true,{"hour":"numeric"},["buddhist","coptic","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"3 AM",[["hour","3"],["literal"," "],["dayPeriod","AM"]]],
  ["ka",true,{"hour":"numeric"},["chinese","dangi"],"3 AM",[["hour","3"],["literal"," "],["dayPeriod","AM"]]],
  ["ka",true,{"hour":"numeric","minute":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04 AM",[["hour","3"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","AM"]]],
  ["ka",true,{"hour":"numeric","minute":"numeric"},["iso8601"],"3:04 AM",[["hour","3"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","AM"]]],
  ["ka",true,{"hour":"numeric","minute":"numeric","second":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04:05 AM",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","AM"]]],
  ["ka",true,{"hour":"numeric","minute":"numeric","second":"numeric"},["iso8601"],"3:04:05 AM",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","AM"]]],
  ["ka",true,{"hour":"2-digit","minute":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04 AM",[["hour","03"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","AM"]]],
  ["ka",true,{"hour":"2-digit","minute":"numeric"},["iso8601"],"03:04 AM",[["hour","03"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","AM"]]],
  ["sq",false,{"hour":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"03",[["hour","03"]]],
  ["sq",false,{"hour":"numeric","minute":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"03:04",[["hour","03"],["literal",":"],["minute","04"]]],
  ["sq",false,{"hour":"numeric","minute":"numeric","second":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"03:04:05",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"]]],
  ["sq",false,{"hour":"2-digit","minute":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"03:04",[["hour","03"],["literal",":"],["minute","04"]]],
  ["sq",true,{"hour":"numeric"},["buddhist","coptic","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"3 p.d.",[["hour","3"],["literal"," "],["dayPeriod","p.d."]]],
  ["sq",true,{"hour":"numeric"},["chinese","dangi"],"3 p.d.",[["hour","3"],["literal"," "],["dayPeriod","p.d."]]],
  ["sq",true,{"hour":"numeric","minute":"numeric"},["buddhist","coptic","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"3:04 p.d.",[["hour","3"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","p.d."]]],
  ["sq",true,{"hour":"numeric","minute":"numeric"},["chinese","dangi"],"3:04 p.d.",[["hour","3"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","p.d."]]],
  ["sq",true,{"hour":"numeric","minute":"numeric","second":"numeric"},["buddhist","coptic","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"3:04:05 p.d.",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","p.d."]]],
  ["sq",true,{"hour":"numeric","minute":"numeric","second":"numeric"},["chinese","dangi"],"3:04:05 p.d.",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","p.d."]]],
  ["sq",true,{"hour":"2-digit","minute":"numeric"},["buddhist","coptic","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"03:04 p.d.",[["hour","03"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","p.d."]]],
  ["sq",true,{"hour":"2-digit","minute":"numeric"},["chinese","dangi"],"03:04 p.d.",[["hour","03"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","p.d."]]],
  ["uz",false,{"hour":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"03",[["hour","03"]]],
  ["uz",false,{"hour":"numeric","minute":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"03:04",[["hour","03"],["literal",":"],["minute","04"]]],
  ["uz",false,{"hour":"numeric","minute":"numeric","second":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"03:04:05",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"]]],
  ["uz",false,{"hour":"2-digit","minute":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"03:04",[["hour","03"],["literal",":"],["minute","04"]]],
  ["uz",true,{"hour":"numeric"},["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3 (TO)",[["hour","3"],["literal"," ("],["dayPeriod","TO"],["literal",")"]]],
  ["uz",true,{"hour":"numeric"},["chinese","dangi"],"3 TO",[["hour","3"],["literal"," "],["dayPeriod","TO"]]],
  ["uz",true,{"hour":"numeric"},["gregory","iso8601"],"3 TO",[["hour","3"],["literal"," "],["dayPeriod","TO"]]],
  ["uz",true,{"hour":"numeric","minute":"numeric"},["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04 (TO)",[["hour","3"],["literal",":"],["minute","04"],["literal"," ("],["dayPeriod","TO"],["literal",")"]]],
  ["uz",true,{"hour":"numeric","minute":"numeric"},["chinese","dangi"],"3:04 TO",[["hour","3"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","TO"]]],
  ["uz",true,{"hour":"numeric","minute":"numeric"},["gregory","iso8601"],"3:04 TO",[["hour","3"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","TO"]]],
  ["uz",true,{"hour":"numeric","minute":"numeric","second":"numeric"},["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04:05 (TO)",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," ("],["dayPeriod","TO"],["literal",")"]]],
  ["uz",true,{"hour":"numeric","minute":"numeric","second":"numeric"},["chinese","dangi"],"3:04:05 TO",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","TO"]]],
  ["uz",true,{"hour":"numeric","minute":"numeric","second":"numeric"},["gregory","iso8601"],"3:04:05 TO",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","TO"]]],
  ["uz",true,{"hour":"2-digit","minute":"numeric"},["buddhist","coptic","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04 (TO)",[["hour","03"],["literal",":"],["minute","04"],["literal"," ("],["dayPeriod","TO"],["literal",")"]]],
  ["uz",true,{"hour":"2-digit","minute":"numeric"},["chinese","dangi"],"03:04 TO",[["hour","03"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","TO"]]],
  ["uz",true,{"hour":"2-digit","minute":"numeric"},["gregory","iso8601"],"03:04 TO",[["hour","03"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","TO"]]],
  ["uz-Cyrl",false,{"hour":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"03",[["hour","03"]]],
  ["uz-Cyrl",false,{"hour":"numeric","minute":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"03:04",[["hour","03"],["literal",":"],["minute","04"]]],
  ["uz-Cyrl",false,{"hour":"numeric","minute":"numeric","second":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"03:04:05",[["hour","03"],["literal",":"],["minute","04"],["literal",":"],["second","05"]]],
  ["uz-Cyrl",false,{"hour":"2-digit","minute":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"03:04",[["hour","03"],["literal",":"],["minute","04"]]],
  ["uz-Cyrl",true,{"hour":"numeric"},["buddhist","coptic","ethioaa","ethiopic","gregory","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","iso8601","japanese","persian","roc"],"3 ТО",[["hour","3"],["literal"," "],["dayPeriod","ТО"]]],
  ["uz-Cyrl",true,{"hour":"numeric"},["chinese","dangi"],"3 ТО",[["hour","3"],["literal"," "],["dayPeriod","ТО"]]],
  ["uz-Cyrl",true,{"hour":"numeric","minute":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04 ТО",[["hour","3"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","ТО"]]],
  ["uz-Cyrl",true,{"hour":"numeric","minute":"numeric"},["gregory","iso8601"],"3:04 ТО",[["hour","3"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","ТО"]]],
  ["uz-Cyrl",true,{"hour":"numeric","minute":"numeric","second":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"3:04:05 ТО",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","ТО"]]],
  ["uz-Cyrl",true,{"hour":"numeric","minute":"numeric","second":"numeric"},["gregory","iso8601"],"3:04:05 ТО",[["hour","3"],["literal",":"],["minute","04"],["literal",":"],["second","05"],["literal"," "],["dayPeriod","ТО"]]],
  ["uz-Cyrl",true,{"hour":"2-digit","minute":"numeric"},["buddhist","chinese","coptic","dangi","ethioaa","ethiopic","hebrew","indian","islamic-civil","islamic-tbla","islamic-umalqura","japanese","persian","roc"],"03:04 ТО",[["hour","03"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","ТО"]]],
  ["uz-Cyrl",true,{"hour":"2-digit","minute":"numeric"},["gregory","iso8601"],"03:04 ТО",[["hour","03"],["literal",":"],["minute","04"],["literal"," "],["dayPeriod","ТО"]]],
]) {
  for (const calendar of calendars) {
    const f = dtf(locale, { calendar, hour12, ...fields });
    const context = locale + " " + calendar + " components " + JSON.stringify(fields) + " " + hour12;
    eq(f.format(isoTime), expected, context);
    eq(describe(f, isoTime), parts, context + " parts");
  }
}

"passed";
