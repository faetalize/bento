//! The system's clock and time zone, through systemd's `timedated`, and its language and formats,
//! through `localed`. Changing them asks for an admin's password where polkit says to.

use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};

const TIMEDATED: &str = "org.freedesktop.timedate1";
const TIMEDATED_PATH: &str = "/org/freedesktop/timedate1";
const LOCALED: &str = "org.freedesktop.locale1";
const LOCALED_PATH: &str = "/org/freedesktop/locale1";

/// What a region's formats are to programs: dates, numbers, money, measures and paper.
const FORMATS: [&str; 5] = [
    "LC_TIME",
    "LC_NUMERIC",
    "LC_MONETARY",
    "LC_MEASUREMENT",
    "LC_PAPER",
];

/// The system's clock.
#[derive(Debug, Clone, PartialEq)]
pub struct Clock {
    /// Whether it's set from the internet, and whether it can be.
    pub automatic: bool,
    pub can_be_automatic: bool,
    /// The time zone, like `Europe/Paris`.
    pub zone: String,
}

pub async fn clock() -> Result<Clock, String> {
    let all = properties(TIMEDATED, TIMEDATED_PATH).await?;
    let get = |key: &str| all.lookup_value(key, None);
    Ok(Clock {
        automatic: get("NTP").and_then(|v| v.get()).unwrap_or(false),
        can_be_automatic: get("CanNTP").and_then(|v| v.get()).unwrap_or(false),
        zone: get("Timezone").and_then(|v| v.get()).unwrap_or_default(),
    })
}

pub async fn set_automatic(on: bool) -> Result<(), String> {
    change(TIMEDATED, TIMEDATED_PATH, "SetNTP", (on, true).to_variant()).await
}

/// Sets the clock to `at`, in microseconds since 1970 in UTC.
pub async fn set_time(at: i64) -> Result<(), String> {
    let args = (at, false, true).to_variant();
    change(TIMEDATED, TIMEDATED_PATH, "SetTime", args).await
}

pub async fn set_zone(zone: &str) -> Result<(), String> {
    let args = (zone, true).to_variant();
    change(TIMEDATED, TIMEDATED_PATH, "SetTimezone", args).await
}

/// The system's language and formats: variables like `LANG=en_GB.UTF-8`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Locale(Vec<String>);

impl Locale {
    fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .filter_map(|set| set.split_once('='))
            .find(|(key, value)| *key == name && !value.is_empty())
            .map(|(_, value)| value)
    }

    pub fn language(&self) -> &str {
        self.get("LANG").unwrap_or("C")
    }

    /// The locale of the formats, when it's not the language's.
    pub fn own_formats(&self) -> Option<&str> {
        self.get("LC_TIME")
    }

    pub fn formats(&self) -> &str {
        self.own_formats().unwrap_or_else(|| self.language())
    }

    pub fn with_language(&self, locale: &str) -> Self {
        // `LANGUAGE` lists languages that go before `LANG`'s.
        self.with(&["LANG", "LANGUAGE"], &[("LANG", locale)])
    }

    /// With the formats of `locale`, or without one, the language's.
    pub fn with_formats(&self, locale: Option<&str>) -> Self {
        let set: Vec<_> = locale
            .iter()
            .flat_map(|locale| FORMATS.map(|name| (name, *locale)))
            .collect();
        self.with(&FORMATS, &set)
    }

    fn with(&self, without: &[&str], set: &[(&str, &str)]) -> Self {
        let kept = self.0.iter().filter(|line| {
            let name = line.split('=').next().unwrap_or_default();
            !without.contains(&name)
        });
        let new = set.iter().map(|(name, value)| format!("{name}={value}"));
        Self(kept.cloned().chain(new).collect())
    }
}

pub async fn locale() -> Result<Locale, String> {
    let all = properties(LOCALED, LOCALED_PATH).await?;
    let set = all.lookup_value("Locale", None).and_then(|v| v.get());
    Ok(Locale(set.unwrap_or_default()))
}

/// Sets the language and the formats, generating them first where the system hasn't yet, which
/// can take a moment.
pub async fn set_locale(locale: &Locale) -> Result<(), String> {
    let args = (&locale.0, true).to_variant();
    change(LOCALED, LOCALED_PATH, "SetLocale", args).await
}

/// Calls `changed` whenever the clock's settings or the locale change, until what it gives is
/// dropped.
pub async fn watch(changed: impl Fn() + Clone + 'static) -> Vec<gio::SignalSubscription> {
    let Ok(bus) = gio::bus_get_future(gio::BusType::System).await else {
        return Vec::new();
    };
    [TIMEDATED, LOCALED]
        .into_iter()
        .map(|name| {
            let changed = changed.clone();
            bus.subscribe_to_signal(
                Some(name),
                Some("org.freedesktop.DBus.Properties"),
                Some("PropertiesChanged"),
                None,
                None,
                gio::DBusSignalFlags::NONE,
                move |_| changed(),
            )
        })
        .collect()
}

/// Whether GeoClue, which finds where the computer is, is installed.
pub async fn has_geoclue() -> bool {
    let names = async {
        let bus = gio::bus_get_future(gio::BusType::System).await.ok()?;
        let reply = bus
            .call_future(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "ListActivatableNames",
                None,
                None,
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await
            .ok()?;
        reply.child_value(0).get::<Vec<String>>()
    };
    names
        .await
        .is_some_and(|names| names.iter().any(|name| name == "org.freedesktop.GeoClue2"))
}

/// Looks for the time zone where the computer is, through `bento-services`, or says why it can't
/// be found.
pub async fn find_zone() -> Result<String, String> {
    let gone = |err: glib::Error| err.message().to_owned();
    let process = gio::Subprocess::newv(
        &["bento-services".as_ref(), "--find-time-zone".as_ref()],
        gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_PIPE,
    )
    .map_err(gone)?;
    let (out, err) = process.communicate_utf8_future(None).await.map_err(gone)?;
    if process.is_successful() {
        return Ok(out.unwrap_or_default().trim().to_owned());
    }
    // The reason is the last thing it says.
    let err = err.unwrap_or_default();
    let why = err.lines().rfind(|line| !line.is_empty());
    Err(why.unwrap_or("bento-services stopped").to_owned())
}

async fn properties(name: &str, path: &str) -> Result<glib::VariantDict, String> {
    let bus = gio::bus_get_future(gio::BusType::System)
        .await
        .map_err(message)?;
    let reply = bus
        .call_future(
            Some(name),
            path,
            "org.freedesktop.DBus.Properties",
            "GetAll",
            Some(&(name,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            Duration::from_secs(10).as_millis() as i32,
        )
        .await
        .map_err(message)?;
    Ok(glib::VariantDict::new(Some(&reply.child_value(0))))
}

async fn change(name: &str, path: &str, method: &str, args: glib::Variant) -> Result<(), String> {
    let bus = gio::bus_get_future(gio::BusType::System)
        .await
        .map_err(message)?;
    bus.call_future(
        Some(name),
        path,
        name,
        method,
        Some(&args),
        None,
        gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION,
        // For as long as the user takes with the password.
        i32::MAX,
    )
    .await
    .map(|_| ())
    .map_err(message)
}

fn message(mut err: glib::Error) -> String {
    if err.matches(gio::DBusError::AccessDenied) || err.matches(gio::DBusError::AuthFailed) {
        return String::from("it needs an admin’s password");
    }
    gio::DBusError::strip_remote_error(&mut err);
    err.message().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locale(set: &[&str]) -> Locale {
        Locale(set.iter().map(|set| set.to_string()).collect())
    }

    #[test]
    fn formats_are_the_languages_until_they_have_their_own() {
        let english = locale(&["LANG=en_GB.UTF-8"]);
        assert_eq!(english.formats(), "en_GB.UTF-8");
        assert_eq!(english.own_formats(), None);
        let mixed = english.with_formats(Some("de_DE.UTF-8"));
        assert_eq!(mixed.language(), "en_GB.UTF-8");
        assert_eq!(mixed.formats(), "de_DE.UTF-8");
        assert_eq!(mixed.0.len(), 1 + FORMATS.len());
        assert_eq!(mixed.with_formats(None), english);
        assert_eq!(locale(&[]).formats(), "C");
    }

    #[test]
    fn another_language_leaves_the_rest_as_it_is() {
        let before = locale(&[
            "LANG=en_GB.UTF-8",
            "LANGUAGE=en_GB:de",
            "LC_TIME=de_DE.UTF-8",
            "LC_COLLATE=C",
        ]);
        let after = before.with_language("fr_FR.UTF-8");
        assert_eq!(after.language(), "fr_FR.UTF-8");
        assert_eq!(after.formats(), "de_DE.UTF-8");
        assert_eq!(after.get("LC_COLLATE"), Some("C"));
        assert_eq!(after.get("LANGUAGE"), None);
    }
}
