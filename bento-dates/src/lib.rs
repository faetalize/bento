//! Dates and times as a language and its region write them, from a locale's POSIX name, like
//! `de_DE.UTF-8`.

use icu_calendar::week::WeekInformation;
use icu_calendar::{Date, Gregorian};
use icu_datetime::fieldsets::{D, E, MDE, T, YM, YMD, YMDE};
use icu_datetime::input::Time;
use icu_datetime::options::YearStyle;
use icu_datetime::pattern::{DateTimePattern, FixedCalendarDateTimeNames, WeekdayNameLength};
use icu_datetime::preferences::HourCycle;
use icu_datetime::scaffold::DateTimeNamesMarker;
use icu_datetime::{DateTimeFormatterPreferences, FixedCalendarDateTimeFormatter};
use icu_decimal::input::Decimal;
use icu_decimal::DecimalFormatter;
use icu_locale_core::{locale, Locale};
use writeable::{TryWriteable as _, Writeable as _};

/// The locale dates are in where the system's is none, like `C`, or one there's no data for:
/// English, written the way most of the world orders it.
const FALLBACK: Locale = locale!("en-001");

/// How a date or a time is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// `14:05`, or `2:05 PM`.
    Time,
    /// `Thu, Sep 24`.
    Short,
    /// `Thursday, September 24, 2026`.
    Long,
    /// `9/24/2026`.
    Numeric,
    /// `September 2026`.
    Month,
    /// `Thu`.
    Weekday,
    /// `Th`.
    WeekdayNarrow,
    /// `24`, in the language's own digits.
    Day,
}

impl Style {
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "time" => Self::Time,
            "short" => Self::Short,
            "long" => Self::Long,
            "numeric" => Self::Numeric,
            "month" => Self::Month,
            "weekday" => Self::Weekday,
            "weekday-narrow" => Self::WeekdayNarrow,
            "day" => Self::Day,
            _ => return None,
        })
    }
}

/// A moment on the wall's clock and calendar, the month and the day from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moment {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
}

type Formatter<F> = FixedCalendarDateTimeFormatter<Gregorian, F>;

/// A pattern like `EEE, d. MMM`, with the names to write it with.
struct Pattern<F: DateTimeNamesMarker> {
    names: FixedCalendarDateTimeNames<Gregorian, F>,
    pattern: DateTimePattern,
}

/// Writes a date with a [`Pattern`]: a macro, since what it may be of is bound to its fields.
macro_rules! write_pattern {
    ($pattern:expr, $date:expr) => {{
        let mut text = String::new();
        let names = $pattern.names.with_pattern_unchecked(&$pattern.pattern);
        // Its names are loaded with it, so there's nothing it can't write.
        let _ = names.format($date).try_write_to(&mut text);
        text
    }};
}

/// Writes dates for one locale.
pub struct Dates {
    time: FixedCalendarDateTimeFormatter<(), T>,
    short: Pattern<MDE>,
    long: Formatter<YMDE>,
    numeric: Formatter<YMD>,
    month: Formatter<YM>,
    weekday: Formatter<E>,
    narrow: Pattern<E>,
    day: Formatter<D>,
    number: DecimalFormatter,
    first_weekday: u8,
}

impl Dates {
    /// For the locale called `name`, with times of 12 or 24 hours.
    pub fn new(name: &str, hour12: bool) -> Self {
        locale_named(name)
            .and_then(|locale| Self::load(&locale, hour12))
            // A locale without data is written with the month's code, like `M09`.
            .filter(|dates| {
                let september = Moment {
                    year: 2026,
                    month: 9,
                    day: 24,
                    hour: 0,
                    minute: 0,
                };
                !dates.text(Style::Long, september).contains("M09")
            })
            .unwrap_or_else(|| Self::load(&FALLBACK, hour12).expect("its data is built in"))
    }

    fn load(locale: &Locale, hour12: bool) -> Option<Self> {
        let mut prefs = DateTimeFormatterPreferences::from(locale);
        prefs.hour_cycle = Some(if hour12 {
            HourCycle::H12
        } else {
            HourCycle::H23
        });
        let mut narrow = FixedCalendarDateTimeNames::try_new(prefs).ok()?;
        narrow
            .include_weekday_names(WeekdayNameLength::StandaloneShort)
            .ok()?;
        let narrow = Pattern {
            names: narrow,
            pattern: "cccccc".parse().ok()?,
        };
        Some(Self {
            time: FixedCalendarDateTimeFormatter::try_new(prefs, T::hm()).ok()?,
            short: short(prefs)?,
            long: Formatter::try_new(prefs, YMDE::long()).ok()?,
            numeric: Formatter::try_new(prefs, YMD::short().with_year_style(YearStyle::Full))
                .ok()?,
            month: Formatter::try_new(prefs, YM::long()).ok()?,
            weekday: Formatter::try_new(prefs, E::medium()).ok()?,
            narrow,
            day: Formatter::try_new(prefs, D::short()).ok()?,
            number: DecimalFormatter::try_new(locale.into(), Default::default()).ok()?,
            first_weekday: WeekInformation::try_new(locale.into()).ok()?.first_weekday as u8 % 7,
        })
    }

    /// `at` in `style`, or nothing for a date that isn't one, like the 31st of June.
    pub fn text(&self, style: Style, at: Moment) -> String {
        let (Ok(date), Ok(time)) = (
            Date::try_new_gregorian(at.year, at.month, at.day),
            Time::try_new(at.hour, at.minute, 0, 0),
        ) else {
            return String::new();
        };
        match style {
            Style::Time => self.time.format(&time).to_string(),
            Style::Short => write_pattern!(self.short, &date),
            Style::Long => self.long.format(&date).to_string(),
            Style::Numeric => self.numeric.format(&date).to_string(),
            Style::Month => self.month.format(&date).to_string(),
            Style::Weekday => self.weekday.format(&date).to_string(),
            Style::WeekdayNarrow => write_pattern!(self.narrow, &date),
            Style::Day => self.day.format(&date).to_string(),
        }
    }

    /// The day weeks start on, from 0 for Sunday to 6 for Saturday.
    pub fn first_weekday(&self) -> u8 {
        self.first_weekday
    }

    /// How a number with thousands and decimals is written, like `1,234.56`.
    pub fn number(&self) -> String {
        let mut number = Decimal::from(123_456);
        number.multiply_pow10(-2);
        self.number.format(&number).to_string()
    }
}

impl std::fmt::Debug for Dates {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Dates")
    }
}

/// The short date: a weekday, a day and a month, by its name. Some languages' own has the month's
/// number, like German's `Do., 24.09.`, and gets its long one's order with short names instead.
fn short(prefs: DateTimeFormatterPreferences) -> Option<Pattern<MDE>> {
    let day = Date::try_new_gregorian(2026, 9, 24).ok()?;
    let pattern_of = |fields| {
        let formatter = Formatter::<MDE>::try_new(prefs, fields).ok()?;
        let pattern = formatter.format(&day).pattern();
        Some(pattern.write_to_string().into_owned())
    };
    let mut pattern = pattern_of(MDE::medium())?;
    if !pattern.contains("MMM") && !pattern.contains("LLL") {
        // Japanese and Korean put a short weekday in brackets, and a long one not.
        let weekday = if pattern.contains("(E") {
            "(EEE)"
        } else {
            "EEE"
        };
        pattern = pattern_of(MDE::long())?
            .replace("EEEE", weekday)
            .replace("cccc", "ccc")
            .replace("MMMM", "MMM")
            .replace("LLLL", "LLL");
    }
    let pattern: DateTimePattern = pattern.parse().ok()?;
    let mut names = FixedCalendarDateTimeNames::try_new(prefs).ok()?;
    names.include_for_pattern(&pattern).ok()?;
    Some(Pattern { names, pattern })
}

/// The locale a POSIX name like `sr_RS.UTF-8@latin` is, or `None` for `C` and the like.
fn locale_named(name: &str) -> Option<Locale> {
    let (name, modifier) = name.split_once('@').unwrap_or((name, ""));
    let name = name.split('.').next().unwrap_or_default();
    if matches!(name, "" | "C" | "POSIX") {
        return None;
    }
    let (language, region) = name.split_once('_').unwrap_or((name, ""));
    let script = match modifier {
        "latin" => "-Latn",
        "cyrillic" => "-Cyrl",
        "devanagari" => "-Deva",
        _ => "",
    };
    let region = match region {
        "" => String::new(),
        region => format!("-{region}"),
    };
    let variant = if modifier == "valencia" {
        "-valencia"
    } else {
        ""
    };
    format!("{language}{script}{region}{variant}").parse().ok()
}

/// The name of the locale programs started with these variables write dates in, `get` giving each
/// one's value.
pub fn dates_locale(get: impl Fn(&str) -> Option<String>) -> String {
    ["LC_ALL", "LC_TIME", "LANG"]
        .iter()
        .filter_map(|name| get(name))
        .find(|value| !value.is_empty())
        .unwrap_or_else(|| String::from("C"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: Moment = Moment {
        year: 2026,
        month: 9,
        day: 24,
        hour: 14,
        minute: 5,
    };

    fn all(name: &str, hour12: bool) -> Vec<String> {
        let dates = Dates::new(name, hour12);
        [
            Style::Time,
            Style::Short,
            Style::Long,
            Style::Numeric,
            Style::Month,
            Style::Weekday,
            Style::WeekdayNarrow,
            Style::Day,
        ]
        .map(|style| dates.text(style, AT).replace('\u{202f}', " "))
        .to_vec()
    }

    #[test]
    fn each_region_writes_dates_its_own_way() {
        assert_eq!(
            all("en_US.UTF-8", true),
            [
                "2:05 PM",
                "Thu, Sep 24",
                "Thursday, September 24, 2026",
                "9/24/2026",
                "September 2026",
                "Thu",
                "Th",
                "24"
            ]
        );
        assert_eq!(
            all("de_DE.UTF-8", false),
            [
                "14:05",
                "Do., 24. Sept.",
                "Donnerstag, 24. September 2026",
                "24.09.2026",
                "September 2026",
                "Do",
                "Do.",
                "24"
            ]
        );
        assert_eq!(all("ja_JP.UTF-8", true)[..2], ["午後2:05", "9月24日(木)"]);
        assert_eq!(all("ko_KR.UTF-8", false)[1], "9월 24일 (목)");
        assert_eq!(all("pt_BR.UTF-8", false)[1], "qui., 24 de set.");
        assert_eq!(all("ar_EG.UTF-8", false)[7], "٢٤");
    }

    #[test]
    fn the_calendar_is_gregorian_wherever_it_is() {
        assert!(all("th_TH.UTF-8", false)[3].contains("2026"));
        assert!(all("en_IR.UTF-8", false)[2].contains("2026"));
    }

    #[test]
    fn a_locale_without_data_is_in_english() {
        let english = all("C", false);
        assert_eq!(english[2], "Thursday, 24 September 2026");
        assert_eq!(all("C.UTF-8", false), english);
        assert_eq!(all("xx_XX.UTF-8", false), english);
        assert_eq!(all("not a locale", false), english);
    }

    #[test]
    fn names_with_modifiers_are_read() {
        let named = |name| locale_named(name).unwrap().to_string();
        assert_eq!(named("sr_RS.UTF-8@latin"), "sr-Latn-RS");
        assert_eq!(named("sr_RS@latin"), "sr-Latn-RS");
        assert_eq!(named("ca_ES.UTF-8@valencia"), "ca-ES-valencia");
        assert_eq!(named("de_DE@euro"), "de-DE");
        assert_eq!(named("eo"), "eo");
    }

    #[test]
    fn weeks_start_on_the_regions_day() {
        let first = |name| Dates::new(name, false).first_weekday();
        assert_eq!(first("en_US.UTF-8"), 0);
        assert_eq!(first("de_DE.UTF-8"), 1);
        assert_eq!(first("ar_EG.UTF-8"), 6);
        assert_eq!(first("C"), 1);
    }

    #[test]
    fn numbers_follow_the_region() {
        assert_eq!(Dates::new("en_US", false).number(), "1,234.56");
        assert_eq!(Dates::new("de_DE", false).number(), "1.234,56");
    }

    #[test]
    fn a_date_that_is_not_one_is_nothing() {
        let dates = Dates::new("en_US", false);
        assert_eq!(dates.text(Style::Long, Moment { day: 31, ..AT }), "");
    }

    #[test]
    fn dates_follow_the_variables_programs_read() {
        let of = |set: &[(&str, &str)]| {
            dates_locale(|name| {
                set.iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value.to_string())
            })
        };
        assert_eq!(of(&[("LANG", "en_US"), ("LC_TIME", "de_DE")]), "de_DE");
        assert_eq!(of(&[("LANG", "en_US"), ("LC_TIME", "")]), "en_US");
        assert_eq!(of(&[("LC_ALL", "fr_FR"), ("LC_TIME", "de_DE")]), "fr_FR");
        assert_eq!(of(&[]), "C");
    }
}
