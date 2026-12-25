//! How dates and times are written: the system's locale for dates, GNOME's 12 or 24-hour clock,
//! which other apps follow too, and the day weeks start on.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;
use gio::SignalSubscription;
use serde_json::{json, Value};

use super::dbus::{self, Soon};

const INTERFACE: &str = "org.gnome.desktop.interface";
const CLOCK_FORMAT: &str = "clock-format";
const CALENDAR: &str = "org.gnome.desktop.calendar";
const WEEK_START: &str = "week-start-day";

const LOCALED: &str = "org.freedesktop.locale1";
const LOCALED_PATH: &str = "/org/freedesktop/locale1";

const DAYS: [&str; 7] = [
    "sunday",
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
];

pub struct FormatsService {
    interface: Option<gio::Settings>,
    calendar: Option<gio::Settings>,
    /// The locale dates are in.
    locale: RefCell<String>,
    watch: RefCell<Option<SignalSubscription>>,
    soon: Soon,
    say: fn(&Value),
}

impl FormatsService {
    pub fn start(say: fn(&Value)) -> Rc<Self> {
        let this = Rc::new(Self {
            interface: settings(INTERFACE, CLOCK_FORMAT),
            calendar: settings(CALENDAR, WEEK_START),
            locale: RefCell::new(
                changed_since_login()
                    .unwrap_or_else(|| bento_dates::dates_locale(|name| std::env::var(name).ok())),
            ),
            watch: RefCell::default(),
            soon: Soon::default(),
            say,
        });
        for (settings, key) in [
            (&this.interface, CLOCK_FORMAT),
            (&this.calendar, WEEK_START),
        ] {
            if let Some(settings) = settings {
                let weak = Rc::downgrade(&this);
                settings.connect_changed(Some(key), move |_, _| {
                    if let Some(this) = weak.upgrade() {
                        this.tell();
                    }
                });
            }
        }
        this.tell();
        let weak = Rc::downgrade(&this);
        glib::spawn_future_local(async move {
            let Some(bus) = dbus::bus(gio::BusType::System).await else {
                return;
            };
            let Some(this) = weak.upgrade() else { return };
            let weak = weak.clone();
            let bus_ = bus.clone();
            let watch = dbus::on_properties_changed(&bus, LOCALED, move |_| {
                let Some(this) = weak.upgrade() else { return };
                let (weak, bus) = (weak.clone(), bus_.clone());
                this.soon.ask(Duration::from_millis(100), move || {
                    glib::spawn_future_local(async move {
                        let locale = system_locale(&bus).await;
                        if let (Some(this), Some(locale)) = (weak.upgrade(), locale) {
                            this.set_locale(locale);
                        }
                    });
                });
            });
            *this.watch.borrow_mut() = Some(watch);
        });
        this
    }

    /// The system's locale changed, which the session's variables hear of at the next login.
    fn set_locale(&self, locale: String) {
        if *self.locale.borrow() == locale {
            return;
        }
        if let Some(path) = changed_path() {
            if let Err(err) = std::fs::write(&path, &locale) {
                eprintln!("bento-services: can't note the new locale: {err}");
            }
        }
        *self.locale.borrow_mut() = locale;
        self.tell();
    }

    fn tell(&self) {
        let hour12 = self
            .interface
            .as_ref()
            .is_some_and(|settings| settings.string(CLOCK_FORMAT) == "12h");
        let start = self
            .calendar
            .as_ref()
            .and_then(|settings| week_start(&settings.string(WEEK_START)));
        (self.say)(&json!({
            "type": "formats",
            "locale": *self.locale.borrow(),
            "hour12": hour12,
            "weekStart": start,
        }));
    }
}

/// `schema`'s settings, where it's installed and has `key`.
fn settings(schema: &str, key: &str) -> Option<gio::Settings> {
    let found = gio::SettingsSchemaSource::default()?.lookup(schema, true)?;
    found.has_key(key).then(|| gio::Settings::new(schema))
}

/// The day from 0 for Sunday, or `None` for `default`, the region's own.
fn week_start(day: &str) -> Option<usize> {
    DAYS.iter().position(|name| *name == day)
}

/// The file that keeps a locale picked since the login, for as long as the session: what starts
/// in it, like this program again as bento restarts, still gets the login's variables.
fn changed_path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join("bento-locale"))
}

fn changed_since_login() -> Option<String> {
    let locale = std::fs::read_to_string(changed_path()?).ok()?;
    (!locale.is_empty()).then_some(locale)
}

/// The locale dates are in from the next login on.
async fn system_locale(bus: &gio::DBusConnection) -> Option<String> {
    let set = dbus::property(bus, LOCALED, LOCALED_PATH, LOCALED, "Locale")
        .await
        .inspect_err(|err| eprintln!("bento-services: can't read the system's locale: {err}"))
        .ok()?
        .get::<Vec<String>>()?;
    Some(dates_locale(&set))
}

/// The locale of dates among variables like `LANG=en_US.UTF-8`.
fn dates_locale(set: &[String]) -> String {
    bento_dates::dates_locale(|name| {
        set.iter()
            .filter_map(|set| set.split_once('='))
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_in_their_own_locale_or_the_languages() {
        let set =
            |set: &[&str]| dates_locale(&set.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(
            set(&["LANG=en_GB.UTF-8", "LC_TIME=de_DE.UTF-8"]),
            "de_DE.UTF-8"
        );
        assert_eq!(set(&["LANG=en_GB.UTF-8", "LC_PAPER=de_DE"]), "en_GB.UTF-8");
        assert_eq!(set(&[]), "C");
    }

    #[test]
    fn weeks_start_on_the_day_picked_or_the_regions() {
        assert_eq!(week_start("sunday"), Some(0));
        assert_eq!(week_start("saturday"), Some(6));
        assert_eq!(week_start("default"), None);
    }
}
