//! The system's language, how it writes dates and numbers, and the day weeks start on. The first
//! two are the system's locale, which `localed` keeps; the last is GNOME's setting, which other
//! calendars read too.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use bento_dates::{Dates, Style};
use gtk::{gio, glib};

use super::clock::{hour12, link_row, moment, settings};
use super::picker::{self, Item};
use crate::locales::{self, Named};
use crate::page::{keep_alive, PageContext};
use crate::system_time::{self, Locale};

const CALENDAR: &str = "org.gnome.desktop.calendar";
const WEEK_START: &str = "week-start-day";

/// The days weeks can start on, by GNOME's names for them, each with its number from Sunday.
const DAYS: &[(&str, &str, u8)] = &[
    ("monday", "Monday", 1),
    ("tuesday", "Tuesday", 2),
    ("wednesday", "Wednesday", 3),
    ("thursday", "Thursday", 4),
    ("friday", "Friday", 5),
    ("saturday", "Saturday", 6),
    ("sunday", "Sunday", 0),
];

struct State {
    ctx: PageContext,
    group: adw::PreferencesGroup,
    language: adw::ActionRow,
    language_label: gtk::Label,
    formats: adw::ActionRow,
    formats_label: gtk::Label,
    /// The week's first day, whose first choice names the region's own.
    week: Option<(gio::Settings, adw::ComboRow, gtk::StringList)>,
    locale: RefCell<Option<Locale>>,
    busy: Cell<bool>,
    showing: Cell<bool>,
    watch: RefCell<Vec<gio::SignalSubscription>>,
}

pub fn build(ctx: &PageContext) -> gtk::Widget {
    let group = adw::PreferencesGroup::builder().title("Region").build();
    let (language, language_label) = link_row("Language");
    language.set_subtitle("For apps, from the next login");
    let (formats, formats_label) = link_row("Formats");
    ctx.anchor("region.language", &language);
    ctx.anchor("region.formats", &formats);
    group.add(&language);
    group.add(&formats);
    let week = settings(CALENDAR, WEEK_START).map(|settings| {
        let names = DAYS.iter().map(|(_, name, _)| *name);
        let choices: Vec<&str> = ["Automatic"].into_iter().chain(names).collect();
        let model = gtk::StringList::new(&choices);
        let row = adw::ComboRow::builder()
            .title("First Day of the Week")
            .model(&model)
            .build();
        ctx.anchor("region.week", &row);
        group.add(&row);
        (settings, row, model)
    });

    let state = Rc::new(State {
        ctx: ctx.clone(),
        group: group.clone(),
        language: language.clone(),
        language_label,
        formats: formats.clone(),
        formats_label,
        week,
        locale: RefCell::default(),
        busy: Cell::new(false),
        showing: Cell::new(false),
        watch: RefCell::default(),
    });
    keep_alive(&group, state.clone());

    let weak = Rc::downgrade(&state);
    language.connect_activated(move |row| {
        if let Some(state) = weak.upgrade() {
            state.pick_language(row);
        }
    });
    let weak = Rc::downgrade(&state);
    formats.connect_activated(move |row| {
        if let Some(state) = weak.upgrade() {
            state.pick_formats(row);
        }
    });
    if let Some((settings, row, _)) = &state.week {
        let weak = Rc::downgrade(&state);
        settings.connect_changed(Some(WEEK_START), move |_, _| {
            if let Some(state) = weak.upgrade() {
                state.show_week();
            }
        });
        let weak = Rc::downgrade(&state);
        let settings = settings.clone();
        row.connect_selected_notify(move |row| {
            if weak.upgrade().is_none_or(|state| state.showing.get()) {
                return;
            }
            let day = match row.selected() as usize {
                0 => "default",
                i => DAYS.get(i - 1).map_or("default", |(id, _, _)| id),
            };
            if settings.string(WEEK_START) != day {
                let _ = settings.set_string(WEEK_START, day);
            }
        });
    }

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
    group.upcast()
}

/// Dates and a number as `dates` writes them, to tell a region's formats by.
fn sample(dates: &Dates) -> String {
    let Ok(now) = glib::DateTime::now_local() else {
        return String::new();
    };
    let now = moment(&now);
    [
        dates.text(Style::Long, now),
        dates.text(Style::Numeric, now),
        dates.number(),
    ]
    .join("  ·  ")
}

impl State {
    fn read(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let locale = system_time::locale().await;
            let Some(state) = weak.upgrade() else { return };
            let why = locale.as_ref().err().map(|why| {
                let why = glib::markup_escape_text(why);
                format!("The language and formats can’t be changed here: {why}")
            });
            state.group.set_description(why.as_deref());
            *state.locale.borrow_mut() = locale.ok();
            state.show();
        });
    }

    fn show(&self) {
        let locale = self.locale.borrow().clone();
        let free = locale.is_some() && !self.busy.get();
        self.language.set_sensitive(free);
        self.formats.set_sensitive(free);
        let name = |id: &str| match id {
            "C" | "C.UTF-8" | "POSIX" => String::from("None"),
            id => locales::named(id).name,
        };
        if let Some(locale) = &locale {
            self.language_label.set_label(&name(locale.language()));
            self.formats_label.set_label(&name(locale.formats()));
            self.formats
                .set_subtitle(&sample(&Dates::new(locale.formats(), hour12())));
        }
        self.show_week();
    }

    fn show_week(&self) {
        let Some((settings, row, model)) = &self.week else {
            return;
        };
        self.showing.set(true);
        let day = settings.string(WEEK_START);
        let selected = DAYS.iter().position(|(id, _, _)| *id == day);
        let locale = self.locale.borrow();
        let own = locale.as_ref().and_then(|locale| {
            let first = Dates::new(locale.formats(), false).first_weekday();
            DAYS.iter().find(|(_, _, number)| *number == first)
        });
        let automatic = match own {
            Some((_, name, _)) => format!("Automatic ({name})"),
            None => String::from("Automatic"),
        };
        if model.string(0).is_none_or(|text| text != automatic) {
            model.splice(0, 1, &[&automatic]);
        }
        row.set_selected(selected.map_or(0, |i| i as u32 + 1));
        self.showing.set(false);
    }

    fn change(self: &Rc<Self>, locale: Locale, done: &'static str) {
        self.busy.set(true);
        self.show();
        let state = self.clone();
        glib::spawn_future_local(async move {
            match system_time::set_locale(&locale).await {
                Ok(()) => state.ctx.toast(done),
                Err(why) => state
                    .ctx
                    .toast(&format!("Couldn’t change the language or formats: {why}")),
            }
            state.busy.set(false);
            state.read();
        });
    }

    fn pick_language(self: &Rc<Self>, row: &adw::ActionRow) {
        let Some(locale) = self.locale.borrow().clone() else {
            return;
        };
        let all = locales::all();
        let items = all
            .iter()
            .map(|named| item(named, locales::same(&named.id, locale.language())))
            .collect();
        let weak = Rc::downgrade(self);
        picker::open(row, "Language", "Search Languages", items, move |i| {
            if let Some(state) = weak.upgrade() {
                let locale = locale.with_language(&all[i].id);
                state.change(locale, "Apps use it from the next login");
            }
        });
    }

    fn pick_formats(self: &Rc<Self>, row: &adw::ActionRow) {
        let Some(locale) = self.locale.borrow().clone() else {
            return;
        };
        let now = glib::DateTime::now_local().ok().map(|now| moment(&now));
        let date = |id: &str| {
            let dates = Dates::new(id, false);
            now.map(|now| dates.text(Style::Numeric, now))
                .unwrap_or_default()
        };
        let all = locales::all();
        let own = locale.own_formats();
        let language = Item {
            title: String::from("Same as Language"),
            subtitle: locales::named(locale.language()).name,
            end: date(locale.language()),
            current: own.is_none(),
            ..Default::default()
        };
        let items = std::iter::once(language)
            .chain(all.iter().map(|named| Item {
                end: date(&named.id),
                ..item(named, own.is_some_and(|own| locales::same(&named.id, own)))
            }))
            .collect();
        let weak = Rc::downgrade(self);
        picker::open(
            row,
            "Formats",
            "Search Languages and Regions",
            items,
            move |i| {
                if let Some(state) = weak.upgrade() {
                    let picked = i.checked_sub(1).map(|i| all[i].id.as_str());
                    state.change(
                        locale.with_formats(picked),
                        "Apps use them from the next login",
                    );
                }
            },
        );
    }
}

fn item(named: &Named, current: bool) -> Item {
    Item {
        title: named.name.clone(),
        // English's own names need no translation.
        subtitle: if named.english == named.name {
            String::new()
        } else {
            named.english.clone()
        },
        current,
        codes: vec![named.id.to_lowercase()],
        ..Default::default()
    }
}
