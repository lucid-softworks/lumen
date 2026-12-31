//! CLDR Gregorian patterns for the newer date locales and the month/year
//! skeletons whose order or grammatical form cannot be obtained from a full date.

#[path = "locale_data.rs"]
mod locale_data;

type Part = (&'static str, String);

pub(super) struct LocaleData {
    key: &'static str,
    date_styles: [&'static str; 4],
    skeletons: &'static [(&'static str, &'static str)],
    // Format then stand-alone contexts, each in abbreviated, wide, narrow order.
    months: [[&'static str; 12]; 6],
    day_name: Option<&'static str>,
    weekdays: Option<[[&'static str; 7]; 6]>,
    eras: [[&'static str; 2]; 3],
    pub(super) time: Option<TimeData>,
}

pub(super) struct TimeData {
    locale: &'static str,
    pub(super) join: [&'static str; 4],
    pub(super) styles: [&'static str; 4],
    pub(super) periods: [&'static str; 2],
    utc_long: &'static str,
}

pub(super) fn lookup(tag: &str) -> Option<&'static LocaleData> {
    let mut fields = tag.split('-');
    let language = fields.next()?;
    let key = match (language, fields.next()) {
        ("es", Some("MX")) => "es-MX",
        ("pt", Some("PT")) => "pt-PT",
        ("uz", Some("Cyrl")) => "uz-Cyrl",
        _ => language,
    };
    let index = locale_data::LOCALES
        .binary_search_by_key(&key, |row| row.key)
        .ok()?;
    Some(&locale_data::LOCALES[index])
}

pub(super) fn is_date_language(lang: &str) -> bool {
    lookup(lang).is_some_and(|row| row.weekdays.is_some())
}

pub(super) fn style_index(style: &str) -> Option<usize> {
    match style {
        "short" => Some(0),
        "medium" => Some(1),
        "long" => Some(2),
        "full" => Some(3),
        _ => None,
    }
}

impl LocaleData {
    fn pattern(&self, key: &str) -> Option<&'static str> {
        let index = self
            .skeletons
            .binary_search_by_key(&key, |(key, _)| *key)
            .ok()?;
        Some(self.skeletons[index].1)
    }

    pub(super) fn name_for_month(
        &self,
        month: u32,
        width: usize,
        standalone: bool,
    ) -> &'static str {
        self.months[width.min(2) + if standalone { 3 } else { 0 }][month as usize - 1]
    }

    pub(super) fn weekday(&self, day: u32, width: usize, standalone: bool) -> Option<&'static str> {
        self.weekdays
            .as_ref()
            .map(|days| days[width.min(2) + if standalone { 3 } else { 0 }][day as usize])
    }

    fn era(&self, width: usize, year: i64) -> &'static str {
        self.eras[width.min(2)][usize::from(year > 0)]
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Components<'a> {
    pub(super) weekday: Option<&'a str>,
    pub(super) era: Option<&'a str>,
    pub(super) year: Option<&'a str>,
    pub(super) month: Option<&'a str>,
    pub(super) day: Option<&'a str>,
}

pub(super) struct DateFields {
    pub(super) year: i64,
    pub(super) month: u32,
    pub(super) day: u32,
    pub(super) weekday: u32,
    pub(super) iso: bool,
}

pub(super) fn alpha_width(value: &str) -> usize {
    match value {
        "long" => 1,
        "narrow" => 2,
        _ => 0,
    }
}

fn month_width(value: &str) -> usize {
    match value {
        "2-digit" => 2,
        "short" => 3,
        "long" => 4,
        "narrow" => 5,
        _ => 1,
    }
}

// CLDR provides the component order and grammatical context; caller options
// can adjust a field's width without moving the surrounding punctuation.
fn month_year_pattern(data: &LocaleData, fields: &Components<'_>) -> Option<&'static str> {
    let month = fields.month.map(month_width)?;
    let era = fields.era.is_some();
    let wide = month == 4 || (data.key == "ca" && month == 5 && !era);
    match (era, wide) {
        (true, true) => data.pattern("GyMMMM").or_else(|| data.pattern("GyMMM")),
        (true, false) => data.pattern("GyMMM"),
        (false, true) => data.pattern("yMMMM").or_else(|| data.pattern("yMMM")),
        (false, false) => data.pattern("yMMM"),
    }
}

fn select_pattern(data: &LocaleData, fields: &Components<'_>) -> Option<&'static str> {
    let is_month_year = fields.year.is_some()
        && fields.month.is_some_and(|month| month_width(month) >= 3)
        && fields.day.is_none()
        && fields.weekday.is_none();
    if is_month_year {
        return month_year_pattern(data, fields);
    }
    // Existing locales cannot advertise broader pattern coverage just because
    // they have month/year data.
    data.weekdays.as_ref()?;
    if fields.era.is_none()
        && fields.year.is_some()
        && fields.day.is_some()
        && fields.month == Some("long")
    {
        // ICU best fit uses the full-width date, not the abbreviated
        // skeleton: e.g. Amharic long dates put the day before the month.
        return Some(data.date_styles[if fields.weekday.is_some() { 3 } else { 2 }]);
    }
    let mut skeleton = String::with_capacity(10);
    if fields.era.is_some() {
        skeleton.push('G');
    }
    if fields.year.is_some() {
        skeleton.push('y');
    }
    let month_start = skeleton.len();
    if let Some(month) = fields.month {
        let width = match month_width(month) {
            1 | 2 => "M",
            4 => "MMMM",
            _ => "MMM",
        };
        skeleton.push_str(width);
    }
    let month_end = skeleton.len();
    if fields.weekday.is_some() {
        skeleton.push('E');
    }
    if fields.day.is_some() {
        skeleton.push('d');
    }
    if let Some(pattern) = data.pattern(&skeleton) {
        return Some(pattern);
    }
    // Most CLDR availableFormats share a single abbreviated skeleton for all
    // textual month widths. Preserve its punctuation and adjust its month field.
    if month_end - month_start == 4 {
        skeleton.remove(month_start);
        if let Some(pattern) = data.pattern(&skeleton) {
            return Some(pattern);
        }
    }
    None
}

fn month_number(field_width: usize, date: &DateFields, fields: Option<&Components<'_>>) -> String {
    let requested = fields.and_then(|f| f.month).map(month_width);
    let width = match requested {
        Some(2) => 2,
        Some(1)
            if fields.is_some_and(|f| f.day == Some("2-digit") && f.year == Some("2-digit")) =>
        {
            1
        }
        _ => field_width,
    };
    if width == 2 {
        format!("{:02}", date.month)
    } else {
        date.month.to_string()
    }
}

/// Interpret CLDR date fields, preserving literal text and grouping adjacent
/// punctuation in one formatToParts literal. M/E are formatting context, L/c
/// are stand-alone (e.g. Catalan de març vs març, Uzbek mart vs Mart).
fn render<'a>(
    pattern: &str,
    data: &LocaleData,
    date: &DateFields,
    fields: Option<&Components<'a>>,
) -> Option<Vec<Part>> {
    let mut parts = Vec::new();
    let mut literal = String::new();
    let mut chars = pattern.chars().peekable();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        if c == '\'' {
            if chars.next_if_eq(&'\'').is_some() {
                literal.push('\'');
            } else {
                quoted = !quoted;
            }
            continue;
        }
        if quoted || !c.is_ascii_alphabetic() {
            literal.push(c);
            continue;
        }
        let mut n = 1;
        while chars.next_if_eq(&c).is_some() {
            n += 1;
        }
        if !literal.is_empty() {
            parts.push(("literal", std::mem::take(&mut literal)));
        }
        let selected = |get: fn(&Components<'a>) -> Option<&'a str>| fields.and_then(get);
        parts.push(match c {
            'd' => {
                let d = date.day;
                (
                    "day",
                    if selected(|s| s.day) == Some("2-digit")
                        || n == 2
                            && !(matches!(data.key, "ka" | "uz-Cyrl")
                                && pattern == data.date_styles[3]
                                && selected(|s| s.day) == Some("numeric"))
                    {
                        format!("{d:02}")
                    } else {
                        d.to_string()
                    },
                )
            }
            'y' => {
                let year = if date.year <= 0 && (!date.iso || selected(|s| s.era).is_some()) {
                    1 - date.year
                } else {
                    date.year
                };
                let short = selected(|s| s.year).map_or(n == 2, |w| w == "2-digit");
                (
                    "year",
                    if short {
                        format!("{:02}", year.rem_euclid(100))
                    } else {
                        year.to_string()
                    },
                )
            }
            'M' | 'L' if n < 3 => ("month", month_number(n, date, fields)),
            'M' | 'L' => {
                let width = selected(|s| s.month).map(month_width).unwrap_or(n);
                (
                    "month",
                    data.name_for_month(date.month, width.saturating_sub(3), c == 'L')
                        .to_owned(),
                )
            }
            'c' | 'E' => {
                let width = selected(|s| s.weekday)
                    .map(alpha_width)
                    .unwrap_or(n.saturating_sub(3));
                // CLDR wide-date skeletons in Catalan normalize weekdays to
                // the regular abbreviated/long forms (narrow ds. matches short).
                let width = if data.key == "ca" && width == 2 {
                    0
                } else {
                    width
                };
                (
                    "weekday",
                    data.weekday(date.weekday, width, c == 'c')?.to_owned(),
                )
            }
            'G' => {
                let width = selected(|s| s.era)
                    .map(alpha_width)
                    .unwrap_or(n.saturating_sub(3));
                ("era", data.era(width, date.year).to_owned())
            }
            _ => return None,
        });
    }
    if quoted {
        return None;
    }
    if !literal.is_empty() {
        parts.push(("literal", literal));
    }
    Some(parts)
}

pub(super) fn date_parts(
    data: &LocaleData,
    style: Option<usize>,
    date: &DateFields,
    fields: &Components<'_>,
    date_only_range: bool,
) -> Option<Vec<Part>> {
    // The named month/year interval layouts are not always the corresponding
    // single-date skeleton. CLDR yMMM/yMMMM for ku has no month/year affixes;
    // GyMMM for Portuguese has no "de" between the month and year.
    if date_only_range
        && fields.year.is_some()
        && fields.month.is_some_and(|month| month_width(month) >= 3)
        && fields.day.is_none()
        && fields.weekday.is_none()
    {
        let pattern = match (data.key, fields.era.is_some()) {
            ("ku", false) => Some("MMM y"),
            ("pt" | "pt-PT", true) => Some("MMM y G"),
            _ => None,
        };
        if let Some(pattern) = pattern {
            return render(pattern, data, date, Some(fields));
        }
    }
    if let Some(style) = style {
        if fields.year.is_some() && fields.month.is_some() && fields.day.is_some() {
            let pattern = data.date_styles[style];
            if !pattern.is_empty() && (style != 3 || fields.weekday.is_some()) {
                return render(pattern, data, date, None);
            }
        }
        // When Temporal trims a style's date fields, choose a matching
        // skeleton rather than reintroducing fields the receiver has no slot for.
    }
    // European Portuguese's Gregorian short/narrow year-month skeleton is
    // numeric. ISO8601 selects the year-first named month instead.
    if date.iso && data.key == "pt-PT" && month_falls_back_to_numeric(data, fields) {
        return render("y MMM", data, date, Some(fields));
    }
    if let Some(pattern) = select_pattern(data, fields) {
        return render(pattern, data, date, Some(fields));
    }
    // A requested weekday can be appended to a partial date. No weekday
    // data is published for locales covered solely by month/year patterns.
    data.weekdays.as_ref()?;
    if fields.weekday.is_none()
        && fields.year.is_some()
        && fields.day.is_some()
        && fields.month.is_none()
        && fields.era.is_none()
    {
        let calendar_year = select_pattern(
            data,
            &Components {
                day: None,
                ..*fields
            },
        )?;
        let day = select_pattern(
            data,
            &Components {
                year: None,
                ..*fields
            },
        )?;
        let mut parts = render(calendar_year, data, date, Some(fields))?;
        let day_name = data.day_name?;
        parts.push(("literal", format!(" ({day_name}: ")));
        parts.extend(render(day, data, date, Some(fields))?);
        parts.push(("literal", ")".to_owned()));
        return Some(parts);
    }
    let weekday = fields.weekday?;
    let remaining = Components {
        weekday: None,
        ..*fields
    };
    let pattern = select_pattern(data, &remaining)?;
    let mut parts = render(pattern, data, date, Some(&remaining))?;
    parts.push(("literal", " ".to_owned()));
    parts.push((
        "weekday",
        data.weekday(date.weekday, alpha_width(weekday), true)?
            .to_owned(),
    ));
    Some(parts)
}

pub(super) fn month_falls_back_to_numeric(data: &LocaleData, fields: &Components<'_>) -> bool {
    fields.month.is_some_and(|m| month_width(m) >= 3)
        && select_pattern(data, fields).is_some_and(|pattern| pattern == "MM/y")
}

impl TimeData {
    // These CLDR clock layouts differ from Gregorian for ISO and lunisolar calendars.
    // Keep locale hour-cycle defaults independent of the selected layout.
    pub(super) fn style_pattern(&self, style: usize, calendar: &str, use12: bool) -> &'static str {
        let lunisolar = matches!(calendar, "chinese" | "dangi");
        if calendar == "iso8601" || (lunisolar && self.locale != "ca") {
            return ["HH:mm", "HH:mm:ss", "HH:mm:ss z", "HH:mm:ss zzzz"][style];
        }
        // Catalan's 12-hour full style drops the zone parentheses.
        if style == 3 && use12 && self.locale == "ca" {
            return "H:mm:ss zzzz";
        }
        // Non-Gregorian Albanian 24-hour styles do not use a comma.
        if !matches!(calendar, "" | "gregory") && !use12 && self.locale == "sq" {
            return ["HH:mm", "HH:mm:ss", "HH:mm:ss z", "HH:mm:ss zzzz"][style];
        }
        // The generic-calendar 12-hour Uzbek style encloses the period rather than the zone.
        if !matches!(calendar, "" | "gregory") && use12 && matches!(self.locale, "uz" | "uz-Cyrl") {
            return [
                self.styles[0],
                self.styles[1],
                if self.locale == "uz" {
                    "H:mm:ss z"
                } else {
                    "HH:mm:ss z"
                },
                if self.locale == "uz" {
                    "H:mm:ss zzzz"
                } else {
                    "HH:mm:ss zzzz"
                },
            ][style];
        }
        self.styles[style]
    }

    pub(super) fn uses_hour12(&self) -> bool {
        self.styles[0].starts_with('h')
    }

    pub(super) fn pad_hour(
        &self,
        style: Option<usize>,
        use12: bool,
        calendar: &str,
        has_minute: bool,
    ) -> bool {
        if let Some(style) = style {
            self.style_pattern(style, calendar, use12).starts_with("HH")
                || self.style_pattern(style, calendar, use12).starts_with("hh")
                || (!use12 && self.uses_hour12())
        } else {
            // A component clock uses its own skeleton, not the preset's width.
            // ISO and lunisolar component clocks always pad 24-hour hours.
            !use12
                && (matches!(calendar, "iso8601" | "chinese" | "dangi")
                    || (self.locale != "ca" && (self.locale != "am" || has_minute)))
        }
    }

    pub(super) fn parenthesized_period(&self, calendar: &str) -> bool {
        !matches!(calendar, "" | "gregory" | "iso8601" | "chinese" | "dangi") && self.locale == "uz"
    }

    pub(super) fn period_separator(
        &self,
        style: Option<usize>,
        has_minute: bool,
        calendar: &str,
    ) -> &'static str {
        if let Some(style) = style {
            if matches!(calendar, "chinese" | "dangi") {
                return " ";
            }
            if !matches!(calendar, "" | "gregory" | "iso8601")
                && matches!(self.locale, "uz" | "uz-Cyrl")
            {
                return if self.locale == "uz" { " (" } else { " " };
            }
            let pattern = self.styles[style];
            if calendar == "iso8601"
                || pattern.contains("\u{202f}a")
                || !self.uses_hour12() && !self.periods[0].eq("AM")
            {
                return "\u{202f}";
            }
        } else {
            if matches!(calendar, "chinese" | "dangi") {
                return " ";
            }
            if calendar == "iso8601" {
                return "\u{202f}";
            }
            if self.parenthesized_period(calendar) {
                return " (";
            }
            if !has_minute
                || !matches!(self.locale, "am" | "ka" | "uz-Cyrl")
                || (self.locale == "uz-Cyrl" && matches!(calendar, "" | "gregory"))
            {
                return "\u{202f}";
            }
        }
        " "
    }
}

pub(super) fn utc_name(tag: &str, zone: &str, style: &str) -> Option<&'static str> {
    if zone != "UTC" || style != "long" {
        return None;
    }
    Some(lookup(tag)?.time.as_ref()?.utc_long)
}
