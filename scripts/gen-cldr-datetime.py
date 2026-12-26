#!/usr/bin/env python3
"""Generate the Gregorian data used by the DateTimeFormat pattern renderer.

Source: unicode-org/cldr-json, cldr-dates-full v48.2.0. See LICENSES/Unicode-3.0.txt.
Run from the checkout with python3 scripts/gen-cldr-datetime.py; alternatively,
set CLDR_DIR to a directory containing pre-downloaded <locale>.json,
<locale>-dateFields.json, and <locale>-timeZoneNames.json files.
Only the added date-locales and the month/year data needed by #1278 are emitted.
"""

import json
import os
from pathlib import Path
import re
import urllib.request

VERSION = "48.2.0"
BASE = f"https://raw.githubusercontent.com/unicode-org/cldr-json/{VERSION}/cldr-json/cldr-dates-full/main"
DATE_LOCALES = ("am", "ca", "ka", "sq", "uz", "uz-Cyrl")
MONTH_YEAR_LOCALES = ("ckb", "es", "es-MX", "ku", "pt", "pt-PT", "ru")
STYLES = ("short", "medium", "long", "full")
WEEKDAYS = ("sun", "mon", "tue", "wed", "thu", "fri", "sat")
WIDTHS = ("abbreviated", "wide", "narrow")


def load(locale, filename):
    local_path = os.environ.get("CLDR_DIR")
    if local_path:
        name = f"{locale}.json" if filename == "ca-gregorian" else f"{locale}-{filename}.json"
        data = json.loads((Path(local_path) / name).read_text(encoding="utf-8"))
    else:
        with urllib.request.urlopen(f"{BASE}/{locale}/{filename}.json", timeout=60) as source:
            data = json.load(source)
    if data["main"][locale]["identity"]["language"] != locale.split("-")[0]:
        raise ValueError(f"Unexpected data for {locale}")
    return data["main"][locale]["dates"]


def rust_string(value):
    # JSON and Rust share escaping for quotes and backslash, but not Unicode escapes.
    return json.dumps(value, ensure_ascii=False)


def tuple_of_strings(values):
    return "(" + ", ".join(map(rust_string, values)) + ")"


def array(values):
    return "[" + ", ".join(map(rust_string, values)) + "]"


def context_names(values, keys):
    return [
        [values[context][width][key] for key in keys]
        for context in ("format", "stand-alone")
        for width in WIDTHS
    ]


def style_join(calendar, style):
    pattern = calendar["dateTimeFormats-atTime"]["standard"][style]
    prefix, suffix = "{1}", "{0}"
    if not pattern.startswith(prefix) or not pattern.endswith(suffix):
        raise ValueError(f"Unsupported date/time join: {pattern!r}")
    return pattern.removeprefix(prefix).removesuffix(suffix).replace("'", "")


def emit_locale(locale, calendar, out):
    all_fields = locale in DATE_LOCALES
    data = calendar["dateTimeFormats"]["availableFormats"]
    if all_fields:
        # Only fields our date renderer handles. Exclude alternates/quarters and
        # week-based dates; time uses the formatter's existing clock path.
        skeletons = {
            key: value for key, value in data.items() if re.fullmatch(r"[GdEMLy]+", key)
        }
    else:
        skeletons = {key: data[key] for key in ("yMMM", "yMMMM", "GyMMM", "GyMMMM") if key in data}
    month_names = context_names(calendar["months"], [str(i) for i in range(1, 13)])
    eras = [
        [calendar["eras"][width][era] for era in ("0", "1")]
        for width in ("eraAbbr", "eraNames", "eraNarrow")
    ]
    out.append("    LocaleData {")
    out.append(f"        key: {rust_string(locale)},")
    out.append(f"        date_styles: {array(calendar['dateFormats'][s] for s in STYLES) if all_fields else '[""; 4]'},")
    out.append("        skeletons: &[")
    out.extend(f"            {tuple_of_strings((key, skeletons[key]))}," for key in sorted(skeletons))
    out.append("        ],")
    out.append("        months: [")
    out.extend(f"            {array(group)}," for group in month_names)
    out.append("        ],")
    if all_fields:
        fields = load(locale, "dateFields")["fields"]
        day_name = fields["day"]["displayName"]
        out.append(f"        day_name: Some({rust_string(day_name)}),")
        out.append("        weekdays: Some([")
        out.extend(f"            {array(group)}," for group in context_names(calendar["days"], WEEKDAYS))
        out.append("        ]),")
    else:
        out.append("        day_name: None,")
        out.append("        weekdays: None,")
    out.append(f"        eras: [{', '.join(array(group) for group in eras)}],")
    if all_fields:
        time_formats = calendar["timeFormats"]
        periods = calendar["dayPeriods"]["format"]["abbreviated"]
        utc = load(locale, "timeZoneNames")["timeZoneNames"]["zone"]["Etc"]["UTC"]
        # CLDR deliberately has no long UTC label for Cyrillic Uzbek.
        # ICU falls back to a localized GMT offset with minutes for that width.
        utc_long = utc.get("long", {}).get("standard", "GMT+00:00")
        out.append("        time: Some(TimeData {")
        out.append(f"            locale: {rust_string(locale)},")
        out.append(f"            join: {array(style_join(calendar, s) for s in STYLES)},")
        out.append(f"            styles: {array(time_formats[s] for s in STYLES)},")
        out.append(f"            periods: {array((periods['am'], periods['pm']))},")
        out.append(f"            utc_long: {rust_string(utc_long)},")
        out.append("        }),")
    else:
        out.append("        time: None,")
    out.append("    },")


def main():
    out = [
        "//! Gregorian date data from CLDR, generated by scripts/gen-cldr-datetime.py.",
        "//! See LICENSES/Unicode-3.0.txt. Do not edit.",
        "",
        "use super::{LocaleData, TimeData};",
        "",
        "#[rustfmt::skip]",
        "pub(super) static LOCALES: &[LocaleData] = &[",
    ]
    for locale in sorted(DATE_LOCALES + MONTH_YEAR_LOCALES):
        emit_locale(locale, load(locale, "ca-gregorian")["calendars"]["gregorian"], out)
    out.extend(["];", ""])
    root = Path(__file__).resolve().parent.parent
    (root / "crates/lumen/src/intl/datetimeformat/locale_data.rs").write_text(
        "\n".join(out), encoding="utf-8"
    )


if __name__ == "__main__":
    main()
