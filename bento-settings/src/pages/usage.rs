//! What used the screen, the microphones and the cameras, from the history `bento-services` keeps:
//! the Privacy page, with all of it, and each app's page on Apps, with its own.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::LazyLock;

use adw::prelude::*;
use bento_privacy::{now, Entry, Kind};
use gtk::{gio, glib};

use super::installed_apps::{installed_apps, App};
use crate::kdl::Value;
use crate::model::{Category, Setting};
use crate::page::{self, keep_alive, PageContext};

const DAY: u64 = 24 * 60 * 60;
/// How many uses show at first, and how many more each time, on Privacy and on an app's page.
const ALL_SHOWN: usize = 50;
const APP_SHOWN: usize = 10;
/// How many days the history can be kept, on the page.
const DAYS: [u16; 4] = [7, 30, 90, 365];

const KINDS: [(Kind, &str, &str); 3] = [
    (Kind::Screen, "Screen", "ph-screencast-symbolic"),
    (Kind::Microphone, "Microphone", "ph-microphone-symbolic"),
    (Kind::Camera, "Camera", "ph-webcam-symbolic"),
];

fn kind_name(kind: Kind) -> &'static str {
    KINDS.iter().find(|(k, ..)| *k == kind).unwrap().1
}

fn kind_icon(kind: Kind) -> gtk::Image {
    gtk::Image::from_icon_name(KINDS.iter().find(|(k, ..)| *k == kind).unwrap().2)
}

pub fn privacy() -> Category {
    Category::custom("privacy", "Privacy", build_privacy)
        .icon("ph-shield-check-symbolic")
        .keywords(&[
            "screen sharing",
            "screencast",
            "recording",
            "microphone",
            "camera",
            "webcam",
        ])
        .search_item(
            "privacy.usage-history",
            "Usage History",
            &["log", "who used", "clear", "microphone", "camera", "screen"],
        )
}

/// The page of the app picked on Apps, which `PageContext::picked_app` says.
pub fn app() -> Category {
    Category::custom("app", "App", build_app)
        .icon("ph-squares-four-symbolic")
        .unlisted()
}

/// The history as it is now, or nothing when it isn't anywhere.
fn entries() -> Vec<Entry> {
    bento_privacy::path().map_or_else(Vec::new, |path| bento_privacy::read(&path, now()))
}

/// Calls `f` when `widget` shows, and as the history changes while it does, which it does every
/// minute while something is in use.
fn follow(widget: &impl IsA<gtk::Widget>, f: impl Fn() + 'static) {
    let f = Rc::new(f);
    {
        let f = f.clone();
        widget.connect_map(move |_| f());
    }
    let monitor = bento_privacy::path().and_then(|path| {
        let file = gio::File::for_path(path);
        file.monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
            .ok()
    });
    let Some(monitor) = monitor else { return };
    let weak = widget.as_ref().downgrade();
    // It says one change several times over.
    let waiting = Rc::new(Cell::new(false));
    monitor.connect_changed(move |_, _, _, _| {
        if waiting.replace(true) {
            return;
        }
        let (weak, f, waiting) = (weak.clone(), f.clone(), waiting.clone());
        glib::timeout_add_local_once(std::time::Duration::from_millis(200), move || {
            waiting.set(false);
            if weak.upgrade().is_some_and(|widget| widget.is_mapped()) {
                f();
            }
        });
    });
    keep_alive(widget, Rc::new(monitor));
}

// ------------------------------------------------------------------------------------------------
// Times.
// ------------------------------------------------------------------------------------------------

fn local(seconds: u64) -> Option<glib::DateTime> {
    glib::DateTime::from_unix_local(i64::try_from(seconds).ok()?).ok()
}

fn clock(seconds: u64) -> String {
    let time = local(seconds).and_then(|time| time.format("%H:%M").ok());
    time.map(String::from).unwrap_or_default()
}

/// The day of `seconds`, like "Today" or "Friday, 12 March", with the year if it's another.
fn day(seconds: u64, now: u64) -> String {
    let (Some(time), Some(today)) = (local(seconds), local(now)) else {
        return String::new();
    };
    let same = |other: &glib::DateTime| time.ymd() == other.ymd();
    if same(&today) {
        return String::from("Today");
    }
    if today.add_days(-1).is_ok_and(|yesterday| same(&yesterday)) {
        return String::from("Yesterday");
    }
    let format = if time.year() == today.year() {
        "%A, %-d %B"
    } else {
        "%-d %B %Y"
    };
    time.format(format).map(String::from).unwrap_or_default()
}

/// How long `seconds` is, like "1 h 45 min".
fn length(seconds: u64) -> String {
    match (seconds / 3600, seconds / 60 % 60) {
        (0, 0) => String::from("Under a minute"),
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}

/// When a use was, and how long: "14:02 – 14:48" over "46 min".
fn when(entry: &Entry, now: u64) -> gtk::Box {
    let (span, long) = match entry.end {
        Some(end) if clock(end) == clock(entry.start) => {
            (clock(entry.start), length(entry.length(now)))
        }
        Some(end) => (
            format!("{} – {}", clock(entry.start), clock(end)),
            length(entry.length(now)),
        ),
        None => (
            format!("Since {}", clock(entry.start)),
            format!("{} so far", length(entry.length(now))),
        ),
    };
    let label = |text: &str, classes: &[&str]| {
        gtk::Label::builder()
            .label(text)
            .xalign(1.)
            .css_classes(classes.iter().map(|c| c.to_string()).collect::<Vec<_>>())
            .build()
    };
    let column = gtk::Box::new(gtk::Orientation::Vertical, 2);
    column.set_valign(gtk::Align::Center);
    column.append(&label(&span, &["numeric"]));
    column.append(&label(&long, &["caption", "dim-label", "numeric"]));
    column
}

fn row(title: &str, subtitle: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .use_markup(false)
        .title(title)
        .subtitle(subtitle)
        .build()
}

/// A row that shows more of a list.
fn more_row(f: impl Fn() + 'static) -> adw::ButtonRow {
    let row = adw::ButtonRow::builder().title("Show More").build();
    row.connect_activated(move |_| f());
    row
}

fn clear_box(column: &gtk::Box) {
    while let Some(child) = column.first_child() {
        column.remove(&child);
    }
}

// ------------------------------------------------------------------------------------------------
// The apps.
// ------------------------------------------------------------------------------------------------

/// An app's icon, or a plain one.
fn app_image(icon: Option<&gio::Icon>) -> gtk::Image {
    let image = match icon {
        Some(icon) => gtk::Image::from_gicon(icon),
        None => gtk::Image::from_icon_name("application-x-executable"),
    };
    image.set_pixel_size(32);
    image
}

/// The id of an installed app as the history has it, without `.desktop`.
fn bare_id(app: &App) -> Option<&str> {
    let id = app.id.as_deref()?;
    Some(id.strip_suffix(".desktop").unwrap_or(id))
}

/// The icon of the app `id`, one that launchers don't show too.
fn icon_of(id: &str) -> Option<gio::Icon> {
    let id = format!("{id}.desktop");
    let mut apps = gio::AppInfo::all().into_iter();
    apps.find(|app| app.id().is_some_and(|own| own == id))?
        .icon()
}

/// What `entries` have in use, like "Screen, microphone and camera in use".
fn in_use<'a>(entries: impl Iterator<Item = &'a Entry> + Clone) -> Option<String> {
    let kinds: Vec<&str> = KINDS
        .iter()
        .filter(|(kind, ..)| {
            let mut entries = entries.clone();
            entries.any(|entry| entry.kind == *kind && entry.end.is_none())
        })
        .map(|(_, name, _)| *name)
        .collect();
    let list = match kinds.as_slice() {
        [] => return None,
        [one] => (*one).to_owned(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    };
    // Only the first is at the start of it.
    let (first, rest) = list.split_at(1);
    Some(format!("{first}{} in use", rest.to_lowercase()))
}

/// The installed apps, each opening its page.
pub fn installed(ctx: &PageContext) -> gtk::Widget {
    let group = adw::PreferencesGroup::builder()
        .title("Installed Apps")
        .build();
    let mut rows = Vec::new();
    for app in installed_apps() {
        let Some(id) = bare_id(&app).map(str::to_owned) else {
            continue;
        };
        let row = row(&app.name, "");
        row.set_activatable(true);
        row.add_prefix(&app_image(app.icon.as_ref()));
        row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        let (ctx, name, picked) = (ctx.clone(), app.name.clone(), id.clone());
        row.connect_activated(move |row| {
            ctx.pick_app(&picked, &name);
            let _ = row.activate_action("win.open-page", Some(&"app".to_variant()));
        });
        group.add(&row);
        rows.push((id, row));
    }
    follow(&group, move || {
        let entries = entries();
        for (id, row) in &rows {
            let own = entries
                .iter()
                .filter(|entry| entry.app_id.as_deref() == Some(id));
            row.set_subtitle(&in_use(own).unwrap_or_default());
        }
    });
    group.upcast()
}

// ------------------------------------------------------------------------------------------------
// Privacy.
// ------------------------------------------------------------------------------------------------

struct Privacy {
    /// The days, or what's there without any.
    list: gtk::Box,
    clear: gtk::Button,
    only: Cell<Option<Kind>>,
    shown: Cell<usize>,
    icons: RefCell<std::collections::HashMap<String, Option<gio::Icon>>>,
}

fn build_privacy(ctx: &PageContext) -> gtk::Widget {
    static KEEPS: LazyLock<Setting> = LazyLock::new(|| {
        Setting::switch("Usage History", "privacy.disable-usage-history", |c| {
            c.privacy.disable_usage_history
        })
        .inverted()
        .subtitle("What used the screen, microphone and camera, kept on this computer")
    });
    let settings = adw::PreferencesGroup::new();
    let keeps = page::setting_row(&KEEPS, ctx);
    ctx.anchor("privacy.usage-history", &keeps);
    settings.add(&keeps);
    settings.add(&days_row(ctx));
    let clear = gtk::Button::builder()
        .label("Clear…")
        .valign(gtk::Align::Center)
        .build();
    let clear_row = row("Clear History", "");
    clear_row.add_suffix(&clear);
    settings.add(&clear_row);

    let kinds = adw::ToggleGroup::builder()
        .halign(gtk::Align::Center)
        .build();
    kinds.add(adw::Toggle::builder().label("All").build());
    for (_, name, _) in KINDS {
        kinds.add(adw::Toggle::builder().label(name).build());
    }
    kinds.set_active(0);

    let list = gtk::Box::new(gtk::Orientation::Vertical, 24);
    let column = gtk::Box::new(gtk::Orientation::Vertical, 24);
    column.append(&settings);
    column.append(&kinds);
    column.append(&list);

    let view = Rc::new(Privacy {
        list,
        clear: clear.clone(),
        only: Cell::new(None),
        shown: Cell::new(ALL_SHOWN),
        icons: RefCell::default(),
    });
    let weak = Rc::downgrade(&view);
    kinds.connect_active_notify(move |kinds| {
        if let Some(view) = weak.upgrade() {
            let at = (kinds.active() as usize).checked_sub(1);
            view.only
                .set(at.and_then(|at| KINDS.get(at)).map(|(kind, ..)| *kind));
            view.shown.set(ALL_SHOWN);
            view.show();
        }
    });
    let weak = Rc::downgrade(&view);
    clear.connect_clicked(move |button| {
        if let Some(view) = weak.upgrade() {
            view.ask_to_clear(button);
        }
    });
    let weak = Rc::downgrade(&view);
    follow(&column, move || {
        if let Some(view) = weak.upgrade() {
            view.show();
        }
    });
    keep_alive(&column, view);
    column.upcast()
}

/// How long the history is kept. One written in the config that isn't among them shows too.
fn days_row(ctx: &PageContext) -> adw::ComboRow {
    let row = adw::ComboRow::builder().title("Keep For").build();
    let options: Rc<RefCell<Vec<u16>>> = Rc::default();
    let updating = Rc::new(Cell::new(false));
    let show = {
        let (row, options, updating) = (row.clone(), options.clone(), updating.clone());
        let store = ctx.store.clone();
        move || {
            if store.is_pending("privacy.usage-history-days") {
                return;
            }
            let privacy = store.config().privacy;
            let mut days = DAYS.to_vec();
            if !days.contains(&privacy.usage_history_days) {
                days.push(privacy.usage_history_days);
                days.sort_unstable();
            }
            updating.set(true);
            if *options.borrow() != days {
                let labels: Vec<String> = days.iter().map(|days| days_label(*days)).collect();
                let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
                row.set_model(Some(&gtk::StringList::new(&labels)));
                *options.borrow_mut() = days;
            }
            let days = options.borrow();
            let at = days.iter().position(|d| *d == privacy.usage_history_days);
            row.set_selected(at.unwrap_or_default() as u32);
            row.set_sensitive(!privacy.disable_usage_history);
            updating.set(false);
        }
    };
    show();
    ctx.store.subscribe(show);
    let store = ctx.store.clone();
    row.connect_selected_notify(move |row| {
        if updating.get() {
            return;
        }
        let Some(days) = options.borrow().get(row.selected() as usize).copied() else {
            return;
        };
        store.edit("privacy.usage-history-days", move |doc| {
            doc.set(
                &["privacy", "usage-history-days"],
                vec![Value::Int(days.into())],
            );
        });
    });
    row
}

fn days_label(days: u16) -> String {
    match days {
        1 => String::from("1 Day"),
        365 => String::from("1 Year"),
        days => format!("{days} Days"),
    }
}

impl Privacy {
    fn show(self: &Rc<Self>) {
        let now = now();
        let all = entries();
        self.clear.set_sensitive(!all.is_empty());
        let only = self.only.get();
        let entries: Vec<&Entry> = all
            .iter()
            .filter(|entry| only.is_none_or(|kind| entry.kind == kind))
            .collect();
        clear_box(&self.list);
        if entries.is_empty() {
            let what = only.map_or("the screen, microphone or camera", |kind| match kind {
                Kind::Screen => "the screen",
                Kind::Microphone => "the microphone",
                Kind::Camera => "the camera",
            });
            let none = adw::ActionRow::builder()
                .title(format!("Nothing has used {what}"))
                .build();
            none.add_css_class("dim-label");
            let group = adw::PreferencesGroup::new();
            group.add(&none);
            self.list.append(&group);
            return;
        }
        let mut group: Option<(String, adw::PreferencesGroup)> = None;
        for entry in entries.iter().take(self.shown.get()) {
            let day = day(entry.start, now);
            if group.as_ref().is_none_or(|(of, _)| *of != day) {
                let new = adw::PreferencesGroup::builder().title(&day).build();
                self.list.append(&new);
                group = Some((day, new));
            }
            let subtitle = format!("{} · {}", kind_name(entry.kind), entry.target);
            let row = row(&entry.app, &subtitle);
            row.add_prefix(&app_image(self.icon(entry).as_ref()));
            row.add_suffix(&when(entry, now));
            group.as_ref().unwrap().1.add(&row);
        }
        if entries.len() > self.shown.get() {
            let weak = Rc::downgrade(self);
            let more = adw::PreferencesGroup::new();
            more.add(&more_row(move || {
                if let Some(view) = weak.upgrade() {
                    view.shown.set(view.shown.get() + ALL_SHOWN);
                    view.show();
                }
            }));
            self.list.append(&more);
        }
    }

    fn icon(&self, entry: &Entry) -> Option<gio::Icon> {
        let id = entry.app_id.as_ref()?;
        let mut icons = self.icons.borrow_mut();
        icons
            .entry(id.clone())
            .or_insert_with(|| icon_of(id))
            .clone()
    }

    fn ask_to_clear(self: &Rc<Self>, parent: &impl IsA<gtk::Widget>) {
        let dialog = adw::AlertDialog::builder()
            .heading("Clear the Usage History?")
            .body("What used the screen, microphone and camera until now is forgotten.")
            .close_response("cancel")
            .default_response("cancel")
            .build();
        dialog.add_responses(&[("cancel", "Cancel"), ("clear", "Clear")]);
        dialog.set_response_appearance("clear", adw::ResponseAppearance::Destructive);
        let weak = Rc::downgrade(self);
        dialog.connect_response(Some("clear"), move |_, _| {
            let Some(view) = weak.upgrade() else { return };
            if let Some(path) = bento_privacy::path() {
                if let Err(err) = bento_privacy::clear(&path) {
                    eprintln!("bento-settings: couldn't clear the usage history: {err}");
                }
            }
            view.show();
        });
        dialog.present(Some(parent));
    }
}

// ------------------------------------------------------------------------------------------------
// An app's page.
// ------------------------------------------------------------------------------------------------

struct AppView {
    ctx: PageContext,
    column: gtk::Box,
    shown: Cell<usize>,
    /// The app it shows, by its id.
    of: RefCell<Option<String>>,
}

fn build_app(ctx: &PageContext) -> gtk::Widget {
    let view = Rc::new(AppView {
        ctx: ctx.clone(),
        column: gtk::Box::new(gtk::Orientation::Vertical, 24),
        shown: Cell::new(APP_SHOWN),
        of: RefCell::default(),
    });
    let column = view.column.clone();
    let weak = Rc::downgrade(&view);
    follow(&column, move || {
        if let Some(view) = weak.upgrade() {
            view.show();
        }
    });
    keep_alive(&column, view);
    column.upcast()
}

impl AppView {
    fn show(self: &Rc<Self>) {
        clear_box(&self.column);
        let Some((id, _)) = self.ctx.picked_app() else {
            return;
        };
        if self.of.replace(Some(id.clone())).as_ref() != Some(&id) {
            self.shown.set(APP_SHOWN);
        }
        let now = now();
        let entries: Vec<Entry> = entries()
            .into_iter()
            .filter(|entry| entry.app_id.as_ref() == Some(&id))
            .collect();

        let privacy = self.ctx.store.config().privacy;
        let days = privacy.usage_history_days;
        let description = match privacy.usage_history() {
            None => String::from("The usage history is off, so nothing new is kept."),
            Some(1) => String::from("How long in the last day"),
            Some(days) => format!("How long in the last {days} days"),
        };
        let kinds = adw::PreferencesGroup::builder()
            .title("Privacy")
            .description(description)
            .build();
        let from = now.saturating_sub(u64::from(days) * DAY);
        for (kind, name, _) in KINDS {
            let own: Vec<&Entry> = entries.iter().filter(|entry| entry.kind == kind).collect();
            let row = row(name, &last_used(&own, now));
            row.add_prefix(&kind_icon(kind));
            let total = own.iter().map(|entry| entry.length_since(from, now)).sum();
            if !own.is_empty() {
                let total = gtk::Label::builder()
                    .label(length(total))
                    .valign(gtk::Align::Center)
                    .css_classes(["dim-label", "numeric"])
                    .build();
                row.add_suffix(&total);
            }
            kinds.add(&row);
        }
        self.column.append(&kinds);
        if entries.is_empty() {
            return;
        }

        let history = adw::PreferencesGroup::builder().title("History").build();
        for entry in entries.iter().take(self.shown.get()) {
            let row = row(&entry.target, &day(entry.start, now));
            row.add_prefix(&kind_icon(entry.kind));
            row.add_suffix(&when(entry, now));
            history.add(&row);
        }
        if entries.len() > self.shown.get() {
            let weak = Rc::downgrade(self);
            history.add(&more_row(move || {
                if let Some(view) = weak.upgrade() {
                    view.shown.set(view.shown.get() + ALL_SHOWN);
                    view.show();
                }
            }));
        }
        self.column.append(&history);
    }
}

/// When the latest of `entries`, which are of one kind, was.
fn last_used(entries: &[&Entry], now: u64) -> String {
    let going = entries.iter().filter(|entry| entry.end.is_none());
    if let Some(since) = going.map(|entry| entry.start).min() {
        return match day(since, now).as_str() {
            "Today" => format!("In use since {}", clock(since)),
            day => format!("In use since {}, {}", small_day(day), clock(since)),
        };
    }
    match entries.iter().filter_map(|entry| entry.end).max() {
        Some(end) => format!("Last used {}, {}", small_day(&day(end, now)), clock(end)),
        None => String::from("Not used"),
    }
}

/// A day inside a sentence: "today", but "Friday, 12 March".
fn small_day(day: &str) -> String {
    match day {
        "Today" | "Yesterday" => day.to_lowercase(),
        _ => day.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(kind: Kind, start: u64, end: Option<u64>) -> Entry {
        Entry {
            id: start.to_string(),
            key: String::from("a"),
            kind,
            app_id: Some(String::from("org.example.Hearth")),
            app: String::from("Hearth"),
            target: String::from("DP-1"),
            start,
            end,
        }
    }

    #[test]
    fn lengths_read_in_hours_and_minutes() {
        assert_eq!(length(59), "Under a minute");
        assert_eq!(length(60 * 46), "46 min");
        assert_eq!(length(3600), "1 h");
        assert_eq!(length(3600 + 45 * 60 + 12), "1 h 45 min");
    }

    #[test]
    fn whats_in_use_is_listed_as_a_sentence() {
        let (screen, mic, camera) = (
            entry(Kind::Screen, 1, None),
            entry(Kind::Microphone, 2, None),
            entry(Kind::Camera, 3, None),
        );
        let ended = entry(Kind::Camera, 4, Some(5));
        let of = |entries: &[Entry]| in_use(entries.iter());
        assert_eq!(of(&[]), None);
        assert_eq!(of(std::slice::from_ref(&ended)), None);
        assert_eq!(of(&[screen.clone(), ended]).unwrap(), "Screen in use");
        assert_eq!(
            of(&[camera, mic, screen]).unwrap(),
            "Screen, microphone and camera in use"
        );
    }

    #[test]
    fn days_are_told_from_now() {
        // Noon, for the hours before and after to be the same day in any time zone near it.
        let today = glib::DateTime::from_local(2027, 3, 16, 12, 0, 0.).unwrap();
        let now = today.to_unix() as u64;
        assert_eq!(day(now - 3600, now), "Today");
        assert_eq!(day(now - DAY, now), "Yesterday");
        assert!(day(now - 4 * DAY, now).contains("12"));
        assert!(day(now - 200 * DAY, now).contains("2026"));
        assert_eq!(
            last_used(&[&entry(Kind::Camera, now - 600, None)], now),
            "In use since 11:50"
        );
        assert_eq!(
            last_used(
                &[&entry(Kind::Camera, now - DAY, Some(now - DAY + 60))],
                now
            ),
            "Last used yesterday, 12:01"
        );
        assert_eq!(last_used(&[], now), "Not used");
    }
}
