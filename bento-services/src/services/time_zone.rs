//! The system's time zone: says when it changes, and with GNOME's automatic time zone on, keeps
//! it to where the computer is.
//!
//! GeoClue says where that is, and Open-Meteo which zone it's in, from its coordinates to about a
//! kilometre. systemd's `timedated` sets it, which asks for an admin's password unless polkit is
//! told not to, as bento's rule for it does.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;
use serde_json::{json, Value};
use soup::prelude::*;

use super::dbus::Soon;
use super::geoclue::Locator;

const LOCALTIME: &str = "/etc/localtime";
const DATETIME: &str = "org.gnome.desktop.datetime";
const AUTOMATIC: &str = "automatic-timezone";
const TIMEDATED: &str = "org.freedesktop.timedate1";
const TIMEDATED_PATH: &str = "/org/freedesktop/timedate1";

/// How long until another try when the network or GeoClue isn't there.
const RETRY: Duration = Duration::from_secs(5 * 60);
/// How long [`find`] waits for GeoClue to know where the computer is.
const PATIENCE: Duration = Duration::from_secs(15);

pub struct TimeZoneService {
    settings: Option<gio::Settings>,
    /// The zone last told of.
    zone: RefCell<Option<String>>,
    locator: RefCell<Option<Rc<Locator>>>,
    /// Goes up as automatic is switched, so that what was under way before is dropped.
    turn: Cell<u64>,
    /// The zone the user wouldn't give the rights to set, not to be asked about again.
    refused: RefCell<Option<String>>,
    monitor: RefCell<Option<gio::FileMonitor>>,
    soon: Soon,
    say: fn(&Value),
}

impl TimeZoneService {
    pub fn start(say: fn(&Value)) -> Rc<Self> {
        let settings = gio::SettingsSchemaSource::default()
            .and_then(|source| source.lookup(DATETIME, true))
            .filter(|schema| schema.has_key(AUTOMATIC))
            .map(|_| gio::Settings::new(DATETIME));
        let this = Rc::new(Self {
            settings,
            zone: RefCell::new(current()),
            locator: RefCell::default(),
            turn: Cell::new(0),
            refused: RefCell::default(),
            monitor: RefCell::default(),
            soon: Soon::default(),
            say,
        });

        // The file itself, so that a zone set without `timedated` is noticed too.
        let file = gio::File::for_path(LOCALTIME);
        match file.monitor_file(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE) {
            Ok(monitor) => {
                let weak = Rc::downgrade(&this);
                monitor.connect_changed(move |_, _, _, _| {
                    let Some(this) = weak.upgrade() else { return };
                    let weak = weak.clone();
                    this.soon.ask(Duration::from_millis(100), move || {
                        if let Some(this) = weak.upgrade() {
                            this.look();
                        }
                    });
                });
                *this.monitor.borrow_mut() = Some(monitor);
            }
            Err(err) => eprintln!("bento-services: can't watch {LOCALTIME}: {err}"),
        }

        if let Some(settings) = &this.settings {
            let weak = Rc::downgrade(&this);
            settings.connect_changed(Some(AUTOMATIC), move |_, _| {
                if let Some(this) = weak.upgrade() {
                    this.follow();
                }
            });
        }
        this.follow();
        this
    }

    fn look(&self) {
        let zone = current();
        if *self.zone.borrow() == zone {
            return;
        }
        (self.say)(&json!({ "type": "time-zone", "name": zone.as_deref().unwrap_or("UTC") }));
        *self.zone.borrow_mut() = zone;
    }

    /// Starts or stops keeping the zone to where the computer is, as the setting says.
    fn follow(self: &Rc<Self>) {
        let turn = self.turn.get() + 1;
        self.turn.set(turn);
        self.locator.take();
        self.refused.take();
        let on = self
            .settings
            .as_ref()
            .is_some_and(|settings| settings.boolean(AUTOMATIC));
        if !on {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let weak_ = weak.clone();
            let locator = Locator::start(move |latitude, longitude| {
                if let Some(this) = weak_.upgrade() {
                    this.arrived(turn, latitude, longitude);
                }
            })
            .await;
            let Some(this) = weak.upgrade().filter(|this| this.turn.get() == turn) else {
                return;
            };
            match locator {
                Ok(locator) => *this.locator.borrow_mut() = Some(locator),
                Err(why) => {
                    eprintln!("bento-services: can't find the time zone: {why}");
                    let weak = Rc::downgrade(&this);
                    glib::timeout_add_local_once(RETRY, move || {
                        if let Some(this) = weak.upgrade().filter(|this| this.turn.get() == turn) {
                            this.follow();
                        }
                    });
                }
            }
        });
    }

    fn arrived(self: &Rc<Self>, turn: u64, latitude: f64, longitude: f64) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let zone = zone_at(latitude, longitude).await;
            let Some(this) = weak.upgrade().filter(|this| this.turn.get() == turn) else {
                return;
            };
            let Some(zone) = zone else {
                glib::timeout_add_local_once(RETRY, move || {
                    if let Some(this) = weak.upgrade().filter(|this| this.turn.get() == turn) {
                        this.arrived(turn, latitude, longitude);
                    }
                });
                return;
            };
            if current().as_deref() == Some(&zone) || this.refused.borrow().as_ref() == Some(&zone)
            {
                return;
            }
            if let Err(err) = set(&zone).await {
                eprintln!("bento-services: can't set the time zone to {zone}: {err}");
                *this.refused.borrow_mut() = Some(zone);
            }
        });
    }
}

/// Whether the zone could be found here, without looking for it, or why not.
pub async fn check() -> Result<(), String> {
    Locator::check().await
}

/// The zone where the computer is, or why it can't be found: what turning automatic on checks.
pub async fn find() -> Result<String, String> {
    let (sender, receiver) = async_channel::bounded(1);
    let locator = Locator::start(move |latitude, longitude| {
        let _ = sender.try_send((latitude, longitude));
    })
    .await?;
    let place = glib::future_with_timeout(PATIENCE, receiver.recv()).await;
    drop(locator);
    let Ok(Ok((latitude, longitude))) = place else {
        return Err(String::from("GeoClue couldn’t tell where you are"));
    };
    zone_at(latitude, longitude)
        .await
        .ok_or_else(|| String::from("Couldn’t look up the time zone. Is the internet there?"))
}

/// The system's time zone, like `Europe/Paris`.
fn current() -> Option<String> {
    zone_of(&std::fs::read_link(LOCALTIME).ok()?)
}

/// The zone a link into the time zones' folder is to.
fn zone_of(target: &Path) -> Option<String> {
    let (_, zone) = target.to_str()?.split_once("zoneinfo/")?;
    Some(zone.to_owned())
}

/// Asks Open-Meteo which time zone a place is in.
async fn zone_at(latitude: f64, longitude: f64) -> Option<String> {
    let session = soup::Session::new();
    session.set_user_agent("bento-services");
    session.set_timeout(15);
    let message = soup::Message::new("GET", &url(latitude, longitude)).ok()?;
    let body = session
        .send_and_read_future(&message, glib::Priority::DEFAULT)
        .await
        .ok()?;
    if message.status() != soup::Status::Ok {
        return None;
    }
    zone_in(&serde_json::from_slice(&body).ok()?)
}

/// To two decimals, about a kilometre, which is as much as a zone's borders need.
fn url(latitude: f64, longitude: f64) -> String {
    format!(
        "https://api.open-meteo.com/v1/forecast?latitude={latitude:.2}&longitude={longitude:.2}\
         &timezone=auto&forecast_days=1"
    )
}

/// The zone in Open-Meteo's answer, if it's one this system knows.
fn zone_in(json: &Value) -> Option<String> {
    let zone = json["timezone"].as_str()?;
    let plain = zone
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/_+-".contains(c));
    let known = plain && glib::TimeZone::from_identifier(Some(zone)).is_some();
    known.then(|| zone.to_owned())
}

/// Sets the system's time zone, the user asked to allow it where polkit says to ask.
async fn set(zone: &str) -> Result<(), glib::Error> {
    let bus = gio::bus_get_future(gio::BusType::System).await?;
    bus.call_future(
        Some(TIMEDATED),
        TIMEDATED_PATH,
        TIMEDATED,
        "SetTimezone",
        Some(&(zone, true).to_variant()),
        None,
        gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION,
        // For as long as the user takes with the password.
        i32::MAX,
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_zone_is_where_the_link_goes() {
        let of = |path: &str| zone_of(Path::new(path));
        assert_eq!(
            of("/usr/share/zoneinfo/Europe/Paris").unwrap(),
            "Europe/Paris"
        );
        assert_eq!(
            of("../usr/share/zoneinfo/America/Argentina/Ushuaia").unwrap(),
            "America/Argentina/Ushuaia"
        );
        assert_eq!(of("/etc/zoneinfo/UTC").unwrap(), "UTC");
        assert_eq!(of("/var/db/something"), None);
    }

    #[test]
    fn a_place_is_asked_about_to_a_kilometre() {
        assert!(url(64.135_48, -21.895_41).contains("latitude=64.14&longitude=-21.90"));
    }

    #[test]
    fn only_a_zone_the_system_knows_is_taken() {
        let answer = |zone: &str| zone_in(&json!({ "timezone": zone }));
        assert_eq!(answer("Europe/Paris").unwrap(), "Europe/Paris");
        assert_eq!(answer("Nowhere/Land"), None);
        assert_eq!(answer("../../etc/passwd"), None);
        assert_eq!(zone_in(&json!({ "error": true })), None);
    }
}
