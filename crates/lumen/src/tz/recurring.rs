//! Recurring transitions beyond the finite TZif tables in `tzdata.rs`.
//! Only the rule after each zone's last transition applies (RFC 9636 §3.3).

use crate::temporal::{civil_from_days, days_from_civil, days_in_month};

// TZif Mm.w.d/time: month, week (5 = last), weekday (Sunday = 0), local
// minutes after midnight. The latter may fall outside the calendar day.
#[derive(Clone, Copy)]
struct M(u8, i64, i64, i64);

impl M {
    fn instant(self, year: i64, before: i32) -> i64 {
        let Self(month, week, weekday, minutes) = self;
        let first = days_from_civil(year, i64::from(month), 1);
        let mut day = (weekday - (first + 4)).rem_euclid(7) + 7 * (week - 1);
        if day >= i64::from(days_in_month(year, month)) {
            day -= 7;
        }
        (first + day) * 86_400 + (minutes - i64::from(before)) * 60
    }
}

/// Include the adjacent years for lookups that cross New Year in either direction.
pub(super) fn near(name: &str, sec: i64) -> Option<impl DoubleEndedIterator<Item = (i64, i32)>> {
    let (standard, daylight, start, end) = rules(name)?;
    let (year, ..) = civil_from_days(sec.div_euclid(86_400));
    Some((year - 1..=year + 1).flat_map(move |y| {
        let a = (start.instant(y, standard), daylight * 60);
        let b = (end.instant(y, daylight), standard * 60);
        if a.0 < b.0 {
            [a, b]
        } else {
            [b, a]
        }
    }))
}

// Group the table keys by the recurring TZif footer in IANA 2026b, matching
// the bundled final offsets. The two offsets are minutes east of UTC.
// Aliases (including Europe/Berlin) use their shared Zone's key.
#[rustfmt::skip]
fn rules(name: &str) -> Option<(i32, i32, M, M)> {
    Some(match name {
        "Antarctica/Troll" =>
            (0, 120, M(3, 5, 0, 60), M(10, 5, 0, 180)),
        "Australia/Lord_Howe" =>
            (630, 660, M(10, 1, 0, 120), M(4, 1, 0, 120)),
        "Pacific/Norfolk" =>
            (660, 720, M(10, 1, 0, 120), M(4, 1, 0, 180)),
        "Pacific/Chatham" =>
            (765, 825, M(9, 5, 0, 165), M(4, 1, 0, 225)),
        "Atlantic/Azores" =>
            (-60, 0, M(3, 5, 0, 0), M(10, 5, 0, 60)),
        "America/Nuuk" | "America/Scoresbysund" =>
            (-120, -60, M(3, 5, 0, -60), M(10, 5, 0, 0)),
        "America/Miquelon" =>
            (-180, -120, M(3, 2, 0, 120), M(11, 1, 0, 120)),
        "America/Santiago" =>
            (-240, -180, M(9, 1, 6, 1440), M(4, 1, 6, 1440)),
        "Pacific/Easter" =>
            (-360, -300, M(9, 1, 6, 1320), M(4, 1, 6, 1320)),
        "Australia/Adelaide" | "Australia/Broken_Hill" =>
            (570, 630, M(10, 1, 0, 120), M(4, 1, 0, 180)),
        "Antarctica/Macquarie" | "Australia/Hobart" | "Australia/Melbourne" |
        "Australia/Sydney" =>
            (600, 660, M(10, 1, 0, 120), M(4, 1, 0, 180)),
        "America/Anchorage" | "America/Juneau" | "America/Metlakatla" | "America/Nome" |
        "America/Sitka" | "America/Yakutat" =>
            (-540, -480, M(3, 2, 0, 120), M(11, 1, 0, 120)),
        "America/Glace_Bay" | "America/Goose_Bay" | "America/Halifax" | "America/Moncton" |
        "America/Thule" | "Atlantic/Bermuda" =>
            (-240, -180, M(3, 2, 0, 120), M(11, 1, 0, 120)),
        "Africa/Ceuta" | "Arctic/Longyearbyen" | "Europe/Amsterdam" | "Europe/Andorra" |
        "Europe/Belgrade" | "Europe/Bratislava" | "Europe/Budapest" | "Europe/Busingen" |
        "Europe/Gibraltar" | "Europe/Madrid" | "Europe/Malta" | "Europe/Monaco" |
        "Europe/Rome" | "Europe/Tirane" | "Europe/Vienna" | "Europe/Warsaw" =>
            (60, 120, M(3, 5, 0, 120), M(10, 5, 0, 180)),
        "America/Havana" =>
            (-300, -240, M(3, 2, 0, 0), M(11, 1, 0, 60)),
        "America/Chicago" | "America/Indiana/Knox" | "America/Indiana/Tell_City" |
        "America/Matamoros" | "America/Menominee" | "America/North_Dakota/Beulah" |
        "America/North_Dakota/Center" | "America/North_Dakota/New_Salem" | "America/Ojinaga" |
        "America/Rankin_Inlet" | "America/Resolute" | "America/Winnipeg" =>
            (-360, -300, M(3, 2, 0, 120), M(11, 1, 0, 120)),
        "Asia/Gaza" | "Asia/Hebron" =>
            (120, 180, M(3, 4, 4, 3000), M(10, 4, 4, 3000)),
        "Asia/Beirut" =>
            (120, 180, M(3, 5, 0, 0), M(10, 5, 0, 0)),
        "Asia/Famagusta" | "Asia/Nicosia" | "Europe/Athens" | "Europe/Bucharest" |
        "Europe/Chisinau" | "Europe/Helsinki" | "Europe/Kyiv" | "Europe/Riga" |
        "Europe/Sofia" | "Europe/Tallinn" | "Europe/Vilnius" =>
            (120, 180, M(3, 5, 0, 180), M(10, 5, 0, 240)),
        "Africa/Cairo" =>
            (120, 180, M(4, 5, 5, 0), M(10, 5, 4, 1440)),
        "America/Detroit" | "America/Grand_Turk" | "America/Indiana/Indianapolis" |
        "America/Indiana/Marengo" | "America/Indiana/Petersburg" | "America/Indiana/Vevay" |
        "America/Indiana/Vincennes" | "America/Indiana/Winamac" | "America/Iqaluit" |
        "America/Kentucky/Louisville" | "America/Kentucky/Monticello" | "America/Nassau" |
        "America/New_York" | "America/Port-au-Prince" =>
            (-300, -240, M(3, 2, 0, 120), M(11, 1, 0, 120)),
        "Europe/Guernsey" =>
            (0, 60, M(3, 5, 0, 60), M(10, 5, 0, 120)),
        "America/Adak" =>
            (-600, -540, M(3, 2, 0, 120), M(11, 1, 0, 120)),
        "Europe/Dublin" =>
            (60, 0, M(10, 5, 0, 120), M(3, 5, 0, 60)),
        "Asia/Jerusalem" =>
            (120, 180, M(3, 4, 4, 1560), M(10, 5, 0, 120)),
        "America/Boise" | "America/Cambridge_Bay" | "America/Ciudad_Juarez" |
        "America/Denver" | "America/Edmonton" | "America/Inuvik" =>
            (-420, -360, M(3, 2, 0, 120), M(11, 1, 0, 120)),
        "America/St_Johns" =>
            (-210, -150, M(3, 2, 0, 120), M(11, 1, 0, 120)),
        "Antarctica/McMurdo" =>
            (720, 780, M(9, 5, 0, 120), M(4, 1, 0, 180)),
        "America/Los_Angeles" | "America/Tijuana" =>
            (-480, -420, M(3, 2, 0, 120), M(11, 1, 0, 120)),
        "Atlantic/Canary" | "Atlantic/Faroe" | "Atlantic/Madeira" | "Europe/Lisbon" =>
            (0, 60, M(3, 5, 0, 60), M(10, 5, 0, 120)),
        _ => return None,
    })
}
