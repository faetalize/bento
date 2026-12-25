//! The system's date, time and time zone, and whether clocks have 12 or 24 hours. The clock and
//! the zone are systemd's `timedated`'s; the automatic zone and the clock's format are GNOME's
//! settings, which other apps read too, and `bento-services` keeps the zone.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use bento_dates::{Dates, Moment, Style};
use gtk::{gio, glib};

use super::picker::{self, Item};
use crate::page::{keep_alive, PageContext};
use crate::system_time::{self, Clock, Locale};
use crate::time_zones;

const INTERFACE: &str = "org.gnome.desktop.interface";
const CLOCK_FORMAT: &str = "clock-format";
const DATETIME: &str = "org.gnome.desktop.datetime";
const AUTOMATIC_ZONE: &str = "automatic-timezone";

const AUTOMATIC_ZONE_SUBTITLE: &str = "Found from where you are. Needs the internet.";

struct State {
    ctx: PageContext,
    group: adw::PreferencesGroup,
    automatic: adw::SwitchRow,
    time: adw::ActionRow,
    time_label: gtk::Label,
    automatic_zone: adw::SwitchRow,
    zone: adw::ActionRow,
    zone_label: gtk::Label,
    datetime: Option<gio::Settings>,
    interface: Option<gio::Settings>,
    clock: RefCell<Option<Clock>>,
    locale: RefCell<Locale>,
    /// Whether where the computer is can be found, or why not; nothing until it's checked.
    location: RefCell<Option<Result<(), String>>>,
    /// Set while a change is on its way, or the time zone is being found.
    busy: Cell<bool>,
    /// Set while the rows show the system, so they don't change it.
    showing: Cell<bool>,
    watch: RefCell<Vec<gio::SignalSubscription>>,
}

/// `schema`'s settings, where it's installed and has `key`.
pub(super) fn settings(schema: &str, key: &str) -> Option<gio::Settings> {
    let found = gio::SettingsSchemaSource::default()?.lookup(schema, true)?;
    found.has_key(key).then(|| gio::Settings::new(schema))
}

/// Whether clocks have 12 hours.
pub(super) fn hour12() -> bool {
    settings(INTERFACE, CLOCK_FORMAT).is_some_and(|settings| settings.string(CLOCK_FORMAT) == "12h")
}

pub(super) fn moment(at: &glib::DateTime) -> Moment {
    Moment {
        year: at.year(),
        month: at.month() as u8,
        day: at.day_of_month() as u8,
        hour: at.hour() as u8,
        minute: at.minute() as u8,
    }
}

/// A row with a value at its end that opens something.
pub(super) fn link_row(title: &str) -> (adw::ActionRow, gtk::Label) {
    let row = adw::ActionRow::builder().activatable(true).build();
    // Plain text, which an `&` would break as markup, so it's said before there's any.
    row.set_use_markup(false);
    row.set_title(title);
    let label = gtk::Label::builder()
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["dim-label"])
        .build();
    row.add_suffix(&label);
    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    (row, label)
}

fn switch_row(title: &str, subtitle: &str) -> adw::SwitchRow {
    let row = adw::SwitchRow::new();
    row.set_use_markup(false);
    row.set_title(title);
    row.set_subtitle(subtitle);
    row
}

pub fn build(ctx: &PageContext) -> gtk::Widget {
    let group = adw::PreferencesGroup::builder().title("Time").build();
    let automatic = switch_row("Automatic Date & Time", "Set from the internet.");
    let (time, time_label) = link_row("Date & Time");
    let automatic_zone = switch_row("Automatic Time Zone", AUTOMATIC_ZONE_SUBTITLE);
    let (zone, zone_label) = link_row("Time Zone");
    ctx.anchor("clock.automatic", &automatic);
    ctx.anchor("clock.time", &time);
    ctx.anchor("clock.automatic-zone", &automatic_zone);
    ctx.anchor("clock.zone", &zone);

    let state = Rc::new(State {
        ctx: ctx.clone(),
        group: group.clone(),
        automatic: automatic.clone(),
        time: time.clone(),
        time_label,
        automatic_zone: automatic_zone.clone(),
        zone: zone.clone(),
        zone_label,
        datetime: settings(DATETIME, AUTOMATIC_ZONE),
        interface: settings(INTERFACE, CLOCK_FORMAT),
        clock: RefCell::default(),
        locale: RefCell::default(),
        location: RefCell::default(),
        busy: Cell::new(false),
        showing: Cell::new(false),
        watch: RefCell::default(),
    });
    keep_alive(&group, state.clone());

    group.add(&automatic);
    group.add(&time);
    // Without GNOME's setting for it there's nowhere to keep that it's on.
    if state.datetime.is_some() {
        group.add(&automatic_zone);
    }
    group.add(&zone);
    if let Some(interface) = &state.interface {
        group.add(&format_row(ctx, &state, interface));
    }

    let weak = Rc::downgrade(&state);
    automatic.connect_active_notify(move |row| {
        let Some(state) = weak.upgrade().filter(|state| !state.showing.get()) else {
            return;
        };
        let on = row.is_active();
        state.change("the date and time", system_time::set_automatic(on));
    });
    let weak = Rc::downgrade(&state);
    automatic_zone.connect_active_notify(move |row| {
        if let Some(state) = weak.upgrade().filter(|state| !state.showing.get()) {
            state.follow_zone(row.is_active());
        }
    });
    let weak = Rc::downgrade(&state);
    time.connect_activated(move |row| {
        if let Some(state) = weak.upgrade() {
            state.pick_time(row);
        }
    });
    let weak = Rc::downgrade(&state);
    zone.connect_activated(move |row| {
        if let Some(state) = weak.upgrade() {
            state.pick_zone(row);
        }
    });
    if let Some(datetime) = &state.datetime {
        let weak = Rc::downgrade(&state);
        datetime.connect_changed(Some(AUTOMATIC_ZONE), move |_, _| {
            if let Some(state) = weak.upgrade() {
                state.show();
            }
        });
    }

    // The time moves on, and the zone changes under it.
    let weak = Rc::downgrade(&state);
    glib::timeout_add_seconds_local(1, move || match weak.upgrade() {
        Some(state) => {
            state.show_time();
            glib::ControlFlow::Continue
        }
        None => glib::ControlFlow::Break,
    });

    state.show();
    let weak = Rc::downgrade(&state);
    glib::spawn_future_local(async move {
        let changed = {
            let weak = weak.clone();
            move || {
                if let Some(state) = weak.upgrade() {
                    state.read();
                }
            }
        };
        let watch = system_time::watch(changed).await;
        if let Some(state) = weak.upgrade() {
            *state.watch.borrow_mut() = watch;
            state.read();
        }
    });
    // Before anyone tries to turn it on.
    let weak = Rc::downgrade(&state);
    glib::spawn_future_local(async move {
        let location = system_time::check_location().await;
        if let Some(state) = weak.upgrade() {
            *state.location.borrow_mut() = Some(location);
            state.show();
        }
    });
    group.upcast()
}

fn format_row(ctx: &PageContext, state: &Rc<State>, settings: &gio::Settings) -> adw::ComboRow {
    let row = adw::ComboRow::builder()
        .title("Clock Format")
        .model(&gtk::StringList::new(&["24-hour", "12-hour"]))
        .build();
    ctx.anchor("clock.format", &row);
    let show = {
        let (row, weak) = (row.clone(), Rc::downgrade(state));
        move |settings: &gio::Settings| {
            row.set_selected(u32::from(settings.string(CLOCK_FORMAT) == "12h"));
            if let Some(state) = weak.upgrade() {
                state.show_time();
            }
        }
    };
    show(settings);
    settings.connect_changed(Some(CLOCK_FORMAT), move |settings, _| show(settings));
    let settings = settings.clone();
    row.connect_selected_notify(move |row| {
        let format = if row.selected() == 1 { "12h" } else { "24h" };
        if settings.string(CLOCK_FORMAT) != format {
            let _ = settings.set_string(CLOCK_FORMAT, format);
        }
    });
    row
}

impl State {
    /// Reads the system's clock and shows it.
    fn read(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let clock = system_time::clock().await;
            let locale = system_time::locale().await.unwrap_or_default();
            let Some(state) = weak.upgrade() else { return };
            let why = clock.as_ref().err().map(|why| {
                let why = glib::markup_escape_text(why);
                format!("The date and time can’t be changed here: {why}")
            });
            state.group.set_description(why.as_deref());
            *state.clock.borrow_mut() = clock.ok();
            *state.locale.borrow_mut() = locale;
            state.show();
        });
    }

    fn show(&self) {
        self.showing.set(true);
        let clock = self.clock.borrow();
        let clock = clock.as_ref();
        let free = clock.is_some() && !self.busy.get();
        let automatic = clock.is_some_and(|clock| clock.automatic);
        self.automatic.set_active(automatic);
        self.automatic
            .set_sensitive(free && clock.is_some_and(|clock| clock.can_be_automatic || automatic));
        self.time.set_sensitive(free && !automatic);

        let follows = self
            .datetime
            .as_ref()
            .is_some_and(|settings| settings.boolean(AUTOMATIC_ZONE));
        if !self.busy.get() {
            self.automatic_zone.set_active(follows);
            self.automatic_zone
                .set_subtitle(match &*self.location.borrow() {
                    Some(Err(why)) => why.as_str(),
                    _ => AUTOMATIC_ZONE_SUBTITLE,
                });
        }
        let can = matches!(&*self.location.borrow(), Some(Ok(())));
        // It can always be turned off.
        self.automatic_zone.set_sensitive(free && (can || follows));
        self.zone.set_sensitive(free && !follows);
        let zone = clock.map(|clock| time_zones::named(&time_zones::all(), &clock.zone).label());
        self.zone_label
            .set_label(zone.as_deref().unwrap_or("Unknown"));
        self.showing.set(false);
        self.show_time();
    }

    /// Now, in the system's zone rather than the one the app started in.
    fn now(&self) -> Option<glib::DateTime> {
        let clock = self.clock.borrow();
        let zone = clock.as_ref().map(|clock| clock.zone.as_str());
        let zone = zone.filter(|zone| !zone.is_empty());
        let zone = zone.and_then(|zone| glib::TimeZone::from_identifier(Some(zone)));
        glib::DateTime::now(&zone.unwrap_or_else(glib::TimeZone::local)).ok()
    }

    fn dates(&self) -> Dates {
        Dates::new(self.locale.borrow().formats(), hour12())
    }

    fn show_time(&self) {
        let Some(now) = self.now().filter(|_| self.group.is_mapped()) else {
            return;
        };
        let (dates, now) = (self.dates(), moment(&now));
        let text = format!(
            "{}  ·  {}",
            dates.text(Style::Short, now),
            dates.text(Style::Time, now)
        );
        if self.time_label.label() != text {
            self.time_label.set_label(&text);
        }
    }

    /// Makes a change that the system may ask a password for, then shows what came of it.
    fn change(
        self: &Rc<Self>,
        what: &'static str,
        change: impl std::future::Future<Output = Result<(), String>> + 'static,
    ) {
        self.busy.set(true);
        self.show_busy();
        let state = self.clone();
        glib::spawn_future_local(async move {
            let done = change.await;
            state.busy.set(false);
            if let Err(why) = done {
                state.ctx.toast(&format!("Couldn’t change {what}: {why}"));
            }
            state.read();
        });
    }

    /// Nothing else is changed while one change is on its way.
    fn show_busy(&self) {
        for row in [
            self.automatic.upcast_ref::<gtk::Widget>(),
            self.time.upcast_ref(),
            self.automatic_zone.upcast_ref(),
            self.zone.upcast_ref(),
        ] {
            row.set_sensitive(false);
        }
    }

    /// Turns the automatic time zone on, once it's known that it can be found, or off.
    fn follow_zone(self: &Rc<Self>, on: bool) {
        let Some(settings) = self.datetime.clone() else {
            return;
        };
        if !on {
            let _ = settings.set_boolean(AUTOMATIC_ZONE, false);
            return;
        }
        self.busy.set(true);
        self.show_busy();
        self.automatic_zone.set_subtitle("Finding where you are…");
        let state = self.clone();
        glib::spawn_future_local(async move {
            let found = system_time::find_zone().await;
            state.busy.set(false);
            match found {
                Ok(_) => {
                    let _ = settings.set_boolean(AUTOMATIC_ZONE, true);
                }
                Err(why) => state
                    .ctx
                    .toast(&format!("Couldn’t find the time zone: {why}")),
            }
            state.show();
        });
    }

    fn pick_zone(self: &Rc<Self>, row: &adw::ActionRow) {
        let zones = time_zones::all();
        let current = self.clock.borrow().as_ref().map(|clock| clock.zone.clone());
        let dates = self.dates();
        let items = zones
            .iter()
            .map(|zone| {
                let now = glib::TimeZone::from_identifier(Some(&zone.id))
                    .and_then(|zone| glib::DateTime::now(&zone).ok());
                let offset = now.as_ref().map(time_zones::offset).unwrap_or_default();
                Item {
                    title: zone.city.clone(),
                    subtitle: if zone.country.is_empty() {
                        offset
                    } else {
                        format!("{}  ·  {offset}", zone.country)
                    },
                    end: now
                        .map(|now| dates.text(Style::Time, moment(&now)))
                        .unwrap_or_default(),
                    current: current.as_ref() == Some(&zone.id),
                    codes: vec![zone.id.to_lowercase()],
                }
            })
            .collect();
        let weak = Rc::downgrade(self);
        picker::open(
            row,
            "Time Zone",
            "Search Cities and Countries",
            items,
            move |i| {
                if let Some(state) = weak.upgrade() {
                    let zone = zones[i].id.clone();
                    state.change("the time zone", async move {
                        system_time::set_zone(&zone).await
                    });
                }
            },
        );
    }

    fn pick_time(self: &Rc<Self>, row: &adw::ActionRow) {
        let Some(now) = self.now() else { return };
        let weak = Rc::downgrade(self);
        time_dialog(row, &now, hour12(), move |at| {
            if let Some(state) = weak.upgrade() {
                let at = at.to_unix() * 1_000_000;
                state.change("the date and time", system_time::set_time(at));
            }
        });
    }
}

/// Opens a dialog with a calendar and a clock that start at `now`, and calls `pick` with what
/// they're set to.
fn time_dialog(
    parent: &impl IsA<gtk::Widget>,
    now: &glib::DateTime,
    hour12: bool,
    pick: impl Fn(glib::DateTime) + 'static,
) {
    let calendar = gtk::Calendar::new();
    calendar.set_date(Some(now));
    calendar.add_css_class("card");

    let spin = |from: f64, to: f64, value: i32| {
        let spin = gtk::SpinButton::with_range(from, to, 1.);
        spin.set_orientation(gtk::Orientation::Vertical);
        spin.set_wrap(true);
        spin.set_value(f64::from(value));
        spin.set_width_chars(2);
        spin
    };
    let hour = if hour12 {
        spin(1., 12., (now.hour() + 11) % 12 + 1)
    } else {
        spin(0., 23., now.hour())
    };
    let minute = spin(0., 59., now.minute());
    for (spin, padded) in [(&hour, !hour12), (&minute, true)] {
        spin.connect_output(move |spin| {
            let value = spin.value_as_int();
            spin.set_text(&if padded {
                format!("{value:02}")
            } else {
                value.to_string()
            });
            glib::Propagation::Stop
        });
    }
    let half = gtk::DropDown::from_strings(&["AM", "PM"]);
    half.set_selected(u32::from(now.hour() >= 12));
    half.set_valign(gtk::Align::Center);
    half.set_visible(hour12);

    let clock = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    clock.set_halign(gtk::Align::Center);
    clock.append(&hour);
    clock.append(&gtk::Label::new(Some(":")));
    clock.append(&minute);
    clock.append(&half);

    let content = gtk::Box::new(gtk::Orientation::Vertical, 18);
    content.add_css_class("dialog-content");
    content.append(&calendar);
    content.append(&clock);

    let cancel = gtk::Button::with_label("Cancel");
    let set = gtk::Button::builder()
        .label("Set")
        .css_classes(["suggested-action"])
        .build();
    let header = adw::HeaderBar::builder()
        .show_start_title_buttons(false)
        .show_end_title_buttons(false)
        .build();
    header.pack_start(&cancel);
    header.pack_end(&set);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&content));
    let dialog = adw::Dialog::builder()
        .title("Date & Time")
        .content_width(360)
        .child(&toolbar)
        .default_widget(&set)
        .build();
    {
        let dialog = dialog.clone();
        cancel.connect_clicked(move |_| {
            dialog.close();
        });
    }
    let zone = now.timezone();
    {
        let dialog = dialog.clone();
        set.connect_clicked(move |_| {
            let date = calendar.date();
            let hour = hour_of(hour.value_as_int(), hour12.then(|| half.selected() == 1));
            let at = glib::DateTime::new(
                &zone,
                date.year(),
                date.month(),
                date.day_of_month(),
                hour,
                minute.value_as_int(),
                0.,
            );
            if let Ok(at) = at {
                pick(at);
            }
            dialog.close();
        });
    }
    dialog.present(Some(parent));
}

/// The hour of the day for what a clock shows, `afternoon` given for one of 12 hours.
fn hour_of(shown: i32, afternoon: Option<bool>) -> i32 {
    match afternoon {
        Some(afternoon) => shown % 12 + if afternoon { 12 } else { 0 },
        None => shown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn twelve_is_the_first_hour_of_each_half() {
        assert_eq!(hour_of(12, Some(false)), 0);
        assert_eq!(hour_of(12, Some(true)), 12);
        assert_eq!(hour_of(1, Some(true)), 13);
        assert_eq!(hour_of(11, Some(false)), 11);
        assert_eq!(hour_of(0, None), 0);
        assert_eq!(hour_of(23, None), 23);
    }
}
