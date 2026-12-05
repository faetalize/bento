//! Displays: where the monitors are, and each one's mode, scale, orientation, variable refresh
//! rate and brightness, like GNOME's Displays page.
//!
//! What the monitors are and do now comes from bento. A change goes to the monitor's `output`
//! block in the config, the one bento uses for it: the first that names its connector, or its
//! make, model and serial. A change that could leave a monitor unusable, like a mode it can't
//! show, asks to be kept, and goes back to what it was if it isn't within a few seconds.
//!
//! Brightness isn't in the config: it's set on the display itself, a laptop panel's backlight or
//! a monitor over its cable with `ddcutil`, the way the shell's control center does.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use adw::prelude::*;
use bento_ipc::{Mode, Monitor};
use gtk::glib;
use niri_config::OutputName;
use niri_ipc::Transform;

use crate::kdl::{Document, Value};
use crate::model::Category;
use crate::page::{self, PageContext};
use crate::store::File;

/// How long a change that asks to be kept waits before going back.
const KEEP_SECONDS: u32 = 20;
/// How often the page asks bento about the monitors while it's showing, for monitors plugged in
/// or out.
const POLL: Duration = Duration::from_millis(1500);
/// The arrangement's height.
const ARRANGEMENT_HEIGHT: i32 = 220;
/// Logical pixels within which an edge of a dropped monitor lines up with another's.
const STICK: f64 = 50.;

pub fn category() -> Category {
    Category::custom("displays", "Displays", build)
        .icon("ph-monitor-symbolic")
        .keywords(&["monitors", "outputs", "screens", "multiple monitors"])
        .search_item(
            "displays.arrangement",
            "Arrangement",
            &["position", "arrange", "left", "right", "above", "below"],
        )
        .search_item(
            "displays.focused-at-startup",
            "Focused at Startup",
            &["primary display", "main monitor", "focus at startup"],
        )
        .search_item("displays.resolution", "Resolution", &["mode", "size"])
        .search_item(
            "displays.refresh-rate",
            "Refresh Rate",
            &["hz", "hertz", "fps", "mode"],
        )
        .search_item(
            "displays.scale",
            "Scale",
            &["hidpi", "zoom", "size", "text size"],
        )
        .search_item(
            "displays.orientation",
            "Orientation",
            &["rotation", "rotate", "portrait", "landscape", "transform"],
        )
        .search_item(
            "displays.vrr",
            "Variable Refresh Rate",
            &["vrr", "freesync", "g-sync", "adaptive sync"],
        )
        .search_item(
            "displays.brightness",
            "Brightness",
            &["backlight", "dim", "ddc", "ddcutil"],
        )
}

/// When variable refresh rate is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Vrr {
    Off,
    On,
    /// Only for windows that a window rule asks it for.
    OnDemand,
}

/// A rectangle in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl Rect {
    fn overlaps(&self, other: &Rect) -> bool {
        self.x < other.x + other.w
            && other.x < self.x + self.w
            && self.y < other.y + other.h
            && other.y < self.y + self.h
    }
}

/// A connected monitor: what bento says about it, and what the config asks of it that bento
/// doesn't say.
#[derive(Debug, Clone, PartialEq)]
struct Display {
    connector: String,
    make: String,
    model: String,
    serial: Option<String>,
    /// Physical size in millimetres.
    physical_size: Option<(f64, f64)>,
    modes: Vec<Mode>,
    current_mode: Option<usize>,
    vrr_supported: bool,
    vrr: Vrr,
    /// Where it is, in logical pixels, if it's on.
    rect: Option<Rect>,
    scale: f64,
    transform: Transform,
    focus_at_startup: bool,
    /// The mode the config asks of it, for one that's off, by its place in `modes`.
    configured_mode: Option<usize>,
    /// What a new `output` block for it is called.
    block_arg: String,
    /// Whether its block is told apart by its connector alone, rather than the way bento does.
    by_connector: bool,
}

/// Tells the `output` block of a display from the others.
#[derive(Clone)]
struct Matcher {
    name: OutputName,
    by_connector: bool,
}

impl Matcher {
    fn matches(&self, block: &str) -> bool {
        if self.by_connector {
            block.eq_ignore_ascii_case(&self.name.connector)
        } else {
            self.name.matches(block)
        }
    }
}

impl Display {
    fn new(monitor: Monitor, config: &niri_config::Config) -> Self {
        let mut display = Self {
            connector: monitor.name,
            make: monitor.make,
            model: monitor.model,
            serial: monitor.serial,
            physical_size: monitor
                .physical_size
                .filter(|size| size.w > 0. && size.h > 0.)
                .map(|size| (size.w, size.h)),
            modes: monitor.modes,
            current_mode: monitor.current_mode,
            vrr_supported: monitor.vrr_supported,
            vrr: Vrr::Off,
            rect: match (monitor.enabled, monitor.position, monitor.size) {
                (true, Some(position), Some(size)) => Some(Rect {
                    x: position.x,
                    y: position.y,
                    w: size.w,
                    h: size.h,
                }),
                _ => None,
            },
            scale: monitor.scale.unwrap_or(1.),
            transform: monitor.transform.unwrap_or(Transform::Normal),
            focus_at_startup: false,
            configured_mode: None,
            block_arg: String::new(),
            by_connector: false,
        };
        display.block_arg = display
            .output_name()
            .format_make_model_serial_or_connector();
        if let Some(output) = config.outputs.find(&display.output_name()) {
            display.vrr = if output.is_vrr_on_demand() {
                Vrr::OnDemand
            } else if output.is_vrr_always_on() {
                Vrr::On
            } else {
                Vrr::Off
            };
            display.focus_at_startup = output.focus_at_startup;
            if display.rect.is_none() {
                // Off: what the config asks of it, which shows when it's turned on.
                display.scale = output.scale.map_or(1., |scale| scale.0);
                display.transform = output.transform;
                display.configured_mode = output.mode.and_then(|mode| {
                    let mode = mode.mode;
                    configured_mode(&display.modes, (mode.width, mode.height), mode.refresh)
                });
            }
        }
        display
    }

    fn enabled(&self) -> bool {
        self.rect.is_some()
    }

    /// The name bento matches `output` blocks against.
    fn output_name(&self) -> OutputName {
        let known = |s: &str| (!s.is_empty() && s != "Unknown").then(|| s.to_owned());
        OutputName {
            connector: self.connector.clone(),
            make: known(&self.make),
            model: known(&self.model),
            serial: self.serial.clone(),
        }
    }

    /// Like "Dell U2720Q", or the connector when it doesn't say.
    fn title(&self) -> String {
        // A make that's only a PNP code, like `PNP(BNQ)`, says nothing a person reads; the model
        // usually names the maker then, like `BenQ EX240N`.
        let make = Some(self.make.as_str()).filter(|make| !make.starts_with("PNP("));
        let known: Vec<&str> = [make.unwrap_or_default(), self.model.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty() && *s != "Unknown")
            .collect();
        if known.is_empty() {
            self.connector.clone()
        } else {
            known.join(" ")
        }
    }

    /// Like "DP-1 · 27″".
    fn subtitle(&self) -> String {
        match self.physical_size {
            Some((w, h)) => {
                let inches = (w * w + h * h).sqrt() / 25.4;
                format!("{} · {inches:.0}″", self.connector)
            }
            None => self.connector.clone(),
        }
    }

    fn matcher(&self) -> Matcher {
        Matcher {
            name: self.output_name(),
            by_connector: self.by_connector,
        }
    }

    /// The mode it shows, or would show when it's on.
    fn mode(&self) -> Option<Mode> {
        self.current_mode
            .or(self.configured_mode)
            .and_then(|idx| self.modes.get(idx).copied())
            .or_else(|| self.modes.iter().find(|mode| mode.preferred).copied())
            .or_else(|| self.modes.first().copied())
    }
}

/// The place in `modes` of the mode at `size` the config asks for: the one nearest `refresh`, in
/// hertz, or the fastest without one, as bento picks it.
fn configured_mode(modes: &[Mode], size: (u16, u16), refresh: Option<f64>) -> Option<usize> {
    let at_size = modes
        .iter()
        .enumerate()
        .filter(|(_, mode)| (mode.width, mode.height) == size);
    match refresh {
        Some(hz) => at_size
            .min_by(|(_, a), (_, b)| {
                let off = |mode: &Mode| (f64::from(mode.refresh_rate) / 1000. - hz).abs();
                off(a).total_cmp(&off(b))
            })
            .map(|(idx, _)| idx),
        None => at_size
            .max_by_key(|(_, mode)| mode.refresh_rate)
            .map(|(idx, _)| idx),
    }
}

/// Each resolution the modes offer, largest first.
fn resolutions(modes: &[Mode]) -> Vec<(u16, u16)> {
    let mut sizes: Vec<(u16, u16)> = Vec::new();
    for mode in modes {
        if !sizes.contains(&(mode.width, mode.height)) {
            sizes.push((mode.width, mode.height));
        }
    }
    sizes.sort_by_key(|(w, h)| std::cmp::Reverse(u32::from(*w) * u32::from(*h)));
    sizes
}

/// The refresh rates offered at a resolution, in millihertz, fastest first.
fn refresh_rates(modes: &[Mode], size: (u16, u16)) -> Vec<u32> {
    let mut rates: Vec<u32> = modes
        .iter()
        .filter(|mode| (mode.width, mode.height) == size)
        .map(|mode| mode.refresh_rate)
        .collect();
    rates.sort_unstable_by(|a, b| b.cmp(a));
    rates.dedup();
    rates
}

/// The mode at `size` nearest to refreshing at `rate`, for a new resolution keeping the refresh
/// rate it can.
fn nearest_mode(modes: &[Mode], size: (u16, u16), rate: u32) -> Option<Mode> {
    modes
        .iter()
        .filter(|mode| (mode.width, mode.height) == size)
        .min_by_key(|mode| mode.refresh_rate.abs_diff(rate))
        .copied()
}

/// A mode as `mode` spells it, like `2560x1440@179.952`.
fn mode_text(mode: &Mode) -> String {
    format!(
        "{}x{}@{:.3}",
        mode.width,
        mode.height,
        f64::from(mode.refresh_rate) / 1000.
    )
}

/// The scales offered: those leaving at least 800×600 logical pixels, and the current one.
fn scales(mode: Option<Mode>, current: f64) -> Vec<f64> {
    let mut scales: Vec<f64> = [1., 1.25, 1.5, 1.75, 2., 2.25, 2.5, 2.75, 3.]
        .into_iter()
        .filter(|scale| {
            mode.is_none_or(|mode| {
                f64::from(mode.width) / scale >= 800. && f64::from(mode.height) / scale >= 600.
            })
        })
        .collect();
    if !scales.iter().any(|scale| (scale - current).abs() < 0.001) {
        scales.push(current);
        scales.sort_by(f64::total_cmp);
    }
    scales
}

/// The orientations offered, as GNOME offers them, and the current one if it's mirrored.
fn orientations(current: Transform) -> Vec<(Transform, &'static str)> {
    let mut list = vec![
        (Transform::Normal, "Landscape"),
        (Transform::_90, "Portrait Right"),
        (Transform::_270, "Portrait Left"),
        (Transform::_180, "Landscape (Flipped)"),
    ];
    let mirrored = match current {
        Transform::Flipped => Some("Landscape, Mirrored"),
        Transform::Flipped90 => Some("Portrait Right, Mirrored"),
        Transform::Flipped270 => Some("Portrait Left, Mirrored"),
        Transform::Flipped180 => Some("Landscape (Flipped), Mirrored"),
        _ => None,
    };
    if let Some(label) = mirrored {
        list.push((current, label));
    }
    list
}

fn transform_text(transform: Transform) -> &'static str {
    match transform {
        Transform::Normal => "normal",
        Transform::_90 => "90",
        Transform::_180 => "180",
        Transform::_270 => "270",
        Transform::Flipped => "flipped",
        Transform::Flipped90 => "flipped-90",
        Transform::Flipped180 => "flipped-180",
        Transform::Flipped270 => "flipped-270",
    }
}

/// Where a monitor dropped at `dropped` goes: touching one of `others` along an edge, overlapping
/// none, as near as it can be to where it was dropped. Edges that come within [`STICK`] of lining
/// up with the monitor it touches line up. With nowhere to go, it stays where it was dropped.
fn snap(dropped: Rect, others: &[Rect]) -> (f64, f64) {
    let Rect { x, y, w, h } = dropped;
    let mut candidates = Vec::new();
    for o in others {
        // Along the other's side, overlapping it by at least a pixel, its edges lined up with
        // the other's when they're near.
        let along = |pos: f64, size: f64, o_pos: f64, o_size: f64| {
            let pos = pos.clamp(o_pos - size + 1., o_pos + o_size - 1.);
            if (pos - o_pos).abs() < STICK {
                o_pos
            } else if (pos + size - (o_pos + o_size)).abs() < STICK {
                o_pos + o_size - size
            } else {
                pos
            }
        };
        let beside_y = along(y, h, o.y, o.h);
        let beside_x = along(x, w, o.x, o.w);
        candidates.push((o.x + o.w, beside_y));
        candidates.push((o.x - w, beside_y));
        candidates.push((beside_x, o.y + o.h));
        candidates.push((beside_x, o.y - h));
    }
    candidates
        .into_iter()
        .filter(|&(cx, cy)| {
            let placed = Rect { x: cx, y: cy, w, h };
            others.iter().all(|o| !placed.overlaps(o))
        })
        .min_by(|a, b| {
            let distance = |(cx, cy): (f64, f64)| (cx - x).powi(2) + (cy - y).powi(2);
            distance(*a).total_cmp(&distance(*b))
        })
        .unwrap_or((x, y))
}

struct View {
    ctx: PageContext,
    column: gtk::Box,
    /// The displays shown, so the page is made again only when they change.
    shown: RefCell<Option<Result<Vec<Display>, String>>>,
    /// The connector of the display whose settings show.
    selected: RefCell<Option<String>>,
    /// Set while a change waits to be kept, so another can't start.
    asking: Cell<bool>,
    brightness: Rc<bento_brightness::BrightnessService>,
    /// The brightness slider showing, with the display it's for and its handler, to move it when
    /// the brightness changes elsewhere.
    slider: RefCell<Option<(String, gtk::Scale, glib::SignalHandlerId)>>,
    /// The brightness row showing, in its group, for the display it's for, to make again when
    /// what the service found changes what it says.
    brightness_row: RefCell<Option<(adw::PreferencesGroup, gtk::Widget, Display)>>,
    /// The outputs that are on, as last shown, to look for the displays' brightness again when
    /// one comes.
    brightness_for: RefCell<Option<Vec<String>>>,
}

fn build(ctx: &PageContext) -> gtk::Widget {
    let view = Rc::new(View {
        ctx: ctx.clone(),
        column: gtk::Box::new(gtk::Orientation::Vertical, 24),
        shown: RefCell::new(None),
        selected: RefCell::new(None),
        asking: Cell::new(false),
        brightness: ctx.brightness.service.clone(),
        slider: RefCell::new(None),
        brightness_row: RefCell::new(None),
        brightness_for: RefCell::new(None),
    });
    refresh(&view, false);
    {
        let weak = Rc::downgrade(&view);
        ctx.brightness.listen(move || {
            let Some(view) = weak.upgrade() else {
                return false;
            };
            brightness_changed(&view);
            true
        });
    }

    // A monitor's own buttons change its brightness too.
    {
        let weak = Rc::downgrade(&view);
        view.column.connect_map(move |_| {
            if let Some(view) = weak.upgrade() {
                view.brightness.refresh();
            }
        });
    }

    // The config changing changes what bento shows, a moment later.
    {
        let weak = Rc::downgrade(&view);
        ctx.store.subscribe(move || {
            let weak = weak.clone();
            glib::timeout_add_local_once(Duration::from_millis(600), move || {
                // Asking bento is for the page showing, not for changes made on other pages.
                if let Some(view) = weak.upgrade().filter(|view| view.column.is_mapped()) {
                    refresh(&view, false);
                }
            });
        });
    }
    // Monitors come and go.
    {
        let weak = Rc::downgrade(&view);
        glib::timeout_add_local(POLL, move || {
            let Some(view) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if view.column.is_mapped() {
                refresh(&view, false);
            }
            glib::ControlFlow::Continue
        });
    }

    let column = view.column.clone();
    page::keep_alive(&column, view);
    column.upcast()
}

fn read(ctx: &PageContext) -> Result<Vec<Display>, String> {
    let monitors = crate::ipc::monitors()?;
    let config = ctx.store.config();
    let mut displays: Vec<Display> = monitors
        .into_iter()
        .map(|monitor| Display::new(monitor, &config))
        .collect();
    name_blocks(&mut displays);
    // Left to right, then top to bottom, as the arrangement shows them, and those that are off
    // after.
    displays.sort_by(|a, b| match (a.rect, b.rect) {
        (Some(a), Some(b)) => a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)),
        (a, b) => b.is_some().cmp(&a.is_some()),
    });
    Ok(displays)
}

/// Makes the page again if the displays changed, or always if `force`.
fn refresh(view: &Rc<View>, force: bool) {
    let displays = read(&view.ctx);
    if !force && view.shown.borrow().as_ref() == Some(&displays) {
        return;
    }
    view.shown.replace(Some(displays.clone()));

    while let Some(child) = view.column.first_child() {
        view.column.remove(&child);
    }
    view.slider.replace(None);
    view.brightness_row.replace(None);
    let displays = match displays {
        Ok(displays) if !displays.is_empty() => displays,
        Ok(_) => {
            view.column
                .append(&message("No Displays", "bento has no monitors connected."));
            return;
        }
        Err(err) => {
            view.column
                .append(&message("Couldn't Read the Displays", &err));
            return;
        }
    };

    // The one picked before, if it's still there, or the first that's on.
    let selected = {
        let picked = view.selected.borrow().clone();
        picked
            .and_then(|name| displays.iter().position(|d| d.connector == name))
            .or_else(|| displays.iter().position(Display::enabled))
            .unwrap_or(0)
    };
    view.selected
        .replace(Some(displays[selected].connector.clone()));

    // A monitor plugged in, or turned on, since the displays were looked for.
    let on: Vec<&Display> = displays.iter().filter(|d| d.enabled()).collect();
    let connectors: Vec<String> = on.iter().map(|d| d.connector.clone()).collect();
    let before = view.brightness_for.replace(Some(connectors.clone()));
    if before.is_some_and(|before| before != connectors) {
        let wanted: Vec<Wanted> = on.iter().map(|d| Wanted::of(d)).collect();
        if redetect_for(&wanted, &found(view), means(view)) {
            view.brightness.detect();
        }
    }

    let mut arranged = false;
    if displays.len() > 1 {
        let on: Vec<&Display> = displays.iter().filter(|d| d.enabled()).collect();
        if on.len() > 1 {
            view.column.append(&arrangement(view, &displays, selected));
            arranged = true;
        }
        view.column.append(&picker(view, &displays, selected));
        view.column.append(&startup_group(view, &displays));
    }
    let group = display_group(view, &displays, selected);
    // Search offers these whatever the displays, so without them it goes to the display's
    // settings, not to rows that are gone.
    if !arranged {
        view.ctx.anchor("displays.arrangement", &group);
    }
    if displays.len() < 2 {
        view.ctx.anchor("displays.focused-at-startup", &group);
    }
    if !displays[selected].enabled() {
        view.ctx.anchor("displays.brightness", &group);
    }
    view.column.append(&group);
    view.column.append(&advanced_group());
}

fn message(title: &str, text: &str) -> gtk::Widget {
    let group = adw::PreferencesGroup::builder().title(title).build();
    let label = gtk::Label::builder()
        .label(text)
        .wrap(true)
        .xalign(0.)
        .css_classes(["dim-label"])
        .build();
    group.add(&label);
    group.upcast()
}

/// Changes the display's `output` block: `f` gets its contents. `what` names the change, so a
/// newer change of the same thing replaces one not saved yet.
fn edit(
    ctx: &PageContext,
    display: &Display,
    what: &str,
    f: impl FnOnce(&mut Document) + Send + 'static,
) {
    edit_file(ctx, display, what, move |doc, matcher, arg| {
        doc.edit_named_block("output", |n| matcher.matches(n), arg, f);
    });
}

/// Names each display's `output` block. A new block goes by make, model and serial where the
/// display gives them, so it follows the display to another port. Two displays that give the
/// same ones, like identical monitors without serials, would share it, so they go by their
/// connectors instead.
fn name_blocks(displays: &mut [Display]) {
    let names: Vec<String> = displays
        .iter()
        .map(|display| {
            display
                .output_name()
                .format_make_model_serial_or_connector()
        })
        .collect();
    for (idx, display) in displays.iter_mut().enumerate() {
        let shared = names
            .iter()
            .enumerate()
            .any(|(other, name)| other != idx && *name == names[idx]);
        display.by_connector = shared;
        display.block_arg = if shared {
            display.connector.clone()
        } else {
            names[idx].clone()
        };
    }
}

/// The file with the `output` block bento uses for the display `matcher` tells, in a config at
/// `main`: the config itself if no file has one.
fn output_file(main: &Path, matcher: &Matcher) -> PathBuf {
    let mut found = None;
    crate::includes::walk(main, &mut |file, name, args| {
        let named = matches!(args.first(), Some(Value::Str(arg)) if matcher.matches(arg));
        if name == "output" && named {
            found = Some(file.to_owned());
        }
        found.is_some()
    });
    found.unwrap_or_else(|| main.to_owned())
}

/// Changes the file with the display's `output` block: `f` gets the file, how to tell the block,
/// and what a new one is called. `what` names the change, so a newer change of the same thing
/// replaces one not saved yet.
fn edit_file(
    ctx: &PageContext,
    display: &Display,
    what: &str,
    f: impl FnOnce(&mut Document, &Matcher, &str) + Send + 'static,
) {
    let matcher = display.matcher();
    let arg = display.block_arg.clone();
    let key = format!("output.{}.{what}", display.connector);
    let edit = move |doc: &mut Document| f(doc, &matcher, &arg);
    let main = ctx.store.config_path().to_owned();
    match output_file(&main, &display.matcher()) {
        file if file == main => ctx.store.edit(&key, edit),
        file => ctx.store.edit_in(File::Included(file), &key, edit),
    }
}

/// Makes a change that could leave a monitor unusable, then asks to keep it. If it isn't kept
/// within [`KEEP_SECONDS`], the display's block goes back to what it was.
fn edit_and_ask(
    view: &Rc<View>,
    anchor: &impl IsA<gtk::Widget>,
    display: &Display,
    what: &str,
    f: impl FnOnce(&mut Document) + Send + 'static,
) {
    if view.asking.replace(true) {
        return;
    }
    // The block as it is just before the change: saved changes run in the order they're made.
    let before: Arc<Mutex<Option<Option<String>>>> = Arc::default();
    {
        let before = before.clone();
        edit_file(&view.ctx, display, "before", move |doc, matcher, _| {
            let block = doc.named_block("output", |n| matcher.matches(n));
            *before.lock().unwrap() = Some(block.map(|block| block.text().to_owned()));
        });
    }
    edit(&view.ctx, display, what, f);

    let dialog = adw::AlertDialog::builder()
        .heading("Keep These Display Settings?")
        .body(keep_body(KEEP_SECONDS))
        .close_response("revert")
        .default_response("keep")
        .build();
    dialog.add_response("revert", "Revert Settings");
    dialog.add_response("keep", "Keep Changes");
    dialog.set_response_appearance("keep", adw::ResponseAppearance::Suggested);

    let left = Rc::new(Cell::new(KEEP_SECONDS));
    let done = Rc::new(Cell::new(false));
    {
        let (dialog, left, done) = (dialog.downgrade(), left.clone(), done.clone());
        glib::timeout_add_seconds_local(1, move || {
            let Some(dialog) = dialog.upgrade().filter(|_| !done.get()) else {
                return glib::ControlFlow::Break;
            };
            left.set(left.get().saturating_sub(1));
            if left.get() == 0 {
                dialog.close();
                return glib::ControlFlow::Break;
            }
            dialog.set_body(&keep_body(left.get()));
            glib::ControlFlow::Continue
        });
    }

    let weak = Rc::downgrade(view);
    let display = display.clone();
    dialog.connect_response(None, move |_, response| {
        done.set(true);
        let Some(view) = weak.upgrade() else { return };
        view.asking.set(false);
        if response == "keep" {
            return;
        }
        let before = before.clone();
        edit_file(&view.ctx, &display, "revert", move |doc, matcher, arg| {
            let Some(old) = before.lock().unwrap().clone() else {
                return;
            };
            let Ok(old) = Document::parse(old.unwrap_or_default()) else {
                return;
            };
            doc.edit_named_block(
                "output",
                |n| matcher.matches(n),
                arg,
                |block| {
                    *block = old;
                },
            );
        });
        // The page shows the old values once bento has them again, as it catches up with the
        // config.
    });
    dialog.present(Some(anchor));
}

fn keep_body(seconds: u32) -> String {
    let unit = if seconds == 1 { "second" } else { "seconds" };
    format!("The previous settings come back in {seconds} {unit}.")
}

/// The monitors as tiles, dragged to where they are on the desk.
fn arrangement(view: &Rc<View>, displays: &[Display], selected: usize) -> gtk::Widget {
    let group = adw::PreferencesGroup::builder()
        .title("Arrangement")
        .description("Drag displays to match how they're set up.")
        .build();
    view.ctx.anchor("displays.arrangement", &group);

    let area = gtk::DrawingArea::builder()
        .height_request(ARRANGEMENT_HEIGHT)
        .hexpand(true)
        .build();
    let fixed = gtk::Fixed::new();
    let overlay = gtk::Overlay::builder()
        .child(&area)
        .css_classes(["card", "display-arrangement"])
        .overflow(gtk::Overflow::Hidden)
        .build();
    overlay.add_overlay(&fixed);

    // The displays that are on, with their tiles.
    let on: Vec<(Display, Rect, gtk::Widget)> = displays
        .iter()
        .enumerate()
        .filter_map(|(idx, display)| {
            let rect = display.rect?;
            let tile = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .valign(gtk::Align::Center)
                .css_classes(["display-tile"])
                .overflow(gtk::Overflow::Hidden)
                .build();
            if idx == selected {
                tile.add_css_class("selected");
            }
            let label = gtk::Label::builder()
                .label(display.title())
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .vexpand(true)
                .valign(gtk::Align::Center)
                .margin_start(6)
                .margin_end(6)
                .build();
            tile.append(&label);
            fixed.put(&tile, 0., 0.);
            Some((display.clone(), rect, tile.upcast()))
        })
        .collect();
    let on = Rc::new(on);

    // Logical pixels to the area's: a scale, and the logical point at its top left.
    let mapping = Rc::new(Cell::new((1., 0., 0.)));
    let lay_out = {
        let (on, mapping) = (on.clone(), mapping.clone());
        move |width: f64, height: f64| {
            let min_x = on.iter().map(|(_, r, _)| r.x).fold(f64::MAX, f64::min);
            let min_y = on.iter().map(|(_, r, _)| r.y).fold(f64::MAX, f64::min);
            let max_x = on
                .iter()
                .map(|(_, r, _)| r.x + r.w)
                .fold(f64::MIN, f64::max);
            let max_y = on
                .iter()
                .map(|(_, r, _)| r.y + r.h)
                .fold(f64::MIN, f64::max);
            let (bw, bh) = (max_x - min_x, max_y - min_y);
            let pad = 24.;
            let scale = ((width - 2. * pad) / bw).min((height - 2. * pad) / bh);
            let origin_x = min_x - (width / scale - bw) / 2.;
            let origin_y = min_y - (height / scale - bh) / 2.;
            mapping.set((scale, origin_x, origin_y));
            for (_, rect, tile) in on.iter() {
                // A gap between tiles that touch, like GNOME's.
                tile.set_size_request(
                    (rect.w * scale - 4.).max(1.) as i32,
                    (rect.h * scale - 4.).max(1.) as i32,
                );
                if let Some(fixed) = tile.parent().and_downcast::<gtk::Fixed>() {
                    fixed.move_(
                        tile,
                        (rect.x - origin_x) * scale + 2.,
                        (rect.y - origin_y) * scale + 2.,
                    );
                }
            }
        }
    };
    area.connect_resize(move |_, width, height| lay_out(f64::from(width), f64::from(height)));

    // Dragging a tile moves it; letting go snaps it beside another and saves where they all
    // are. A tile clicked without moving shows its display's settings.
    let drag = gtk::GestureDrag::new();
    let dragging: Rc<Cell<Option<(usize, f64, f64)>>> = Rc::default();
    {
        let (on, dragging, fixed) = (on.clone(), dragging.clone(), fixed.clone());
        drag.connect_drag_begin(move |_, x, y| {
            let hit = on.iter().position(|(_, _, tile)| {
                tile.compute_bounds(&fixed).is_some_and(|bounds| {
                    bounds.contains_point(&gtk::graphene::Point::new(x as f32, y as f32))
                })
            });
            dragging.set(hit.map(|idx| {
                let (tx, ty) = on[idx]
                    .2
                    .compute_bounds(&fixed)
                    .map_or((0., 0.), |b| (f64::from(b.x()), f64::from(b.y())));
                (idx, tx, ty)
            }));
        });
    }
    {
        let (on, dragging, fixed) = (on.clone(), dragging.clone(), fixed.clone());
        drag.connect_drag_update(move |_, dx, dy| {
            if let Some((idx, tx, ty)) = dragging.get() {
                fixed.move_(&on[idx].2, tx + dx, ty + dy);
            }
        });
    }
    {
        let weak = Rc::downgrade(view);
        let (on, dragging, mapping) = (on.clone(), dragging.clone(), mapping.clone());
        drag.connect_drag_end(move |_, dx, dy| {
            let Some(view) = weak.upgrade() else { return };
            let Some((idx, _, _)) = dragging.take() else {
                return;
            };
            if dx.abs() < 4. && dy.abs() < 4. {
                view.selected.replace(Some(on[idx].0.connector.clone()));
                refresh(&view, true);
                return;
            }
            let (scale, _, _) = mapping.get();
            let moved = on[idx].1;
            let dropped = Rect {
                x: moved.x + dx / scale,
                y: moved.y + dy / scale,
                ..moved
            };
            let others: Vec<Rect> = on
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != idx)
                .map(|(_, (_, rect, _))| *rect)
                .collect();
            let (x, y) = snap(dropped, &others);
            if (x, y) == (moved.x, moved.y) {
                // Back where it was.
                refresh(&view, true);
                return;
            }
            let mut rects: Vec<Rect> = on.iter().map(|(_, rect, _)| *rect).collect();
            rects[idx].x = x;
            rects[idx].y = y;
            // Starting from 0, 0, which keeps the config's numbers small.
            let min_x = rects.iter().map(|r| r.x).fold(f64::MAX, f64::min);
            let min_y = rects.iter().map(|r| r.y).fold(f64::MAX, f64::min);
            for ((display, _, _), rect) in on.iter().zip(&rects) {
                let x = (rect.x - min_x).round() as i64;
                let y = (rect.y - min_y).round() as i64;
                edit(&view.ctx, display, "position", move |block| {
                    block.set_node(
                        &["position"],
                        Vec::new(),
                        vec![
                            (String::from("x"), Value::Int(x)),
                            (String::from("y"), Value::Int(y)),
                        ],
                    );
                });
            }
            // The tile stays where it was dropped until bento has the new places, which makes
            // the page again.
        });
    }
    overlay.add_controller(drag);

    group.add(&overlay);
    group.upcast()
}

/// Which display's settings show, when there's more than one.
fn picker(view: &Rc<View>, displays: &[Display], selected: usize) -> gtk::Widget {
    let toggles = adw::ToggleGroup::builder()
        .halign(gtk::Align::Center)
        .build();
    for display in displays {
        toggles.add(
            adw::Toggle::builder()
                .name(&display.connector)
                .label(display.title())
                .tooltip(display.subtitle())
                .build(),
        );
    }
    toggles.set_active_name(Some(&displays[selected].connector));
    let weak = Rc::downgrade(view);
    toggles.connect_active_name_notify(move |toggles| {
        let (Some(view), Some(name)) = (weak.upgrade(), toggles.active_name()) else {
            return;
        };
        if view.selected.borrow().as_deref() != Some(name.as_str()) {
            view.selected.replace(Some(name.to_string()));
            // After the toggle finishes changing.
            let weak = Rc::downgrade(&view);
            glib::idle_add_local_once(move || {
                if let Some(view) = weak.upgrade() {
                    refresh(&view, true);
                }
            });
        }
    });
    toggles.upcast()
}

/// Which display has focus when bento starts.
fn startup_group(view: &Rc<View>, displays: &[Display]) -> gtk::Widget {
    let group = adw::PreferencesGroup::new();
    let mut labels = vec![String::from("Automatic")];
    labels.extend(displays.iter().map(Display::title));
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let row = adw::ComboRow::builder()
        .title("Focused at Startup")
        .model(&gtk::StringList::new(&labels))
        .build();
    view.ctx.anchor("displays.focused-at-startup", &row);
    let current = displays.iter().position(|d| d.focus_at_startup);
    row.set_selected(current.map_or(0, |idx| idx as u32 + 1));

    let displays = displays.to_vec();
    let ctx = view.ctx.clone();
    row.connect_selected_notify(move |row| {
        let chosen = (row.selected() as usize).checked_sub(1);
        // Only one: bento focuses the first it finds.
        for (idx, display) in displays.iter().enumerate() {
            let on = chosen == Some(idx);
            if on != display.focus_at_startup {
                edit(&ctx, display, "focus-at-startup", move |block| {
                    if on {
                        block.set(&["focus-at-startup"], Vec::new());
                    } else {
                        block.remove(&["focus-at-startup"]);
                    }
                });
            }
        }
    });
    group.add(&row);
    group.upcast()
}

/// The settings of one display.
fn display_group(view: &Rc<View>, displays: &[Display], selected: usize) -> gtk::Widget {
    let display = &displays[selected];
    // Untitled: the picker above already names the display, and its tooltip gives
    // the connector and size.
    let group = adw::PreferencesGroup::new();

    if displays.len() > 1 {
        let row = adw::SwitchRow::builder()
            .title("Enabled")
            .active(display.enabled())
            .build();
        // The last display that's on stays on.
        let others_on = displays
            .iter()
            .enumerate()
            .any(|(idx, d)| idx != selected && d.enabled());
        row.set_sensitive(!display.enabled() || others_on);
        let weak = Rc::downgrade(view);
        let display = display.clone();
        row.connect_active_notify(move |row| {
            let Some(view) = weak.upgrade() else { return };
            let on = row.is_active();
            edit_and_ask(&view, row, &display, "off", move |block| {
                if on {
                    block.remove(&["off"]);
                } else {
                    block.set(&["off"], Vec::new());
                }
            });
        });
        group.add(&row);
    }

    let mode = display.mode();
    if let Some(mode) = mode {
        group.add(&resolution_row(view, display, mode));
        group.add(&refresh_row(view, display, mode));
    }
    group.add(&scale_row(view, display, mode));
    group.add(&orientation_row(view, display));
    if display.vrr_supported {
        group.add(&vrr_row(view, display));
    }
    if display.enabled() {
        let row = brightness_row(view, display);
        group.add(&row);
        view.brightness_row
            .replace(Some((group.clone(), row, display.clone())));
    }
    group.upcast()
}

/// What the brightness row can show for a display.
#[derive(Debug, PartialEq)]
enum Brightness {
    /// The displays are still being looked for.
    Checking,
    /// It can be set: its id for the service, and its value from 0 to 1.
    Set(String, f64),
    /// A laptop panel the kernel shows no backlight for.
    NoBacklight,
    /// A monitor, without `ddcutil` to ask it.
    NeedsDdcutil,
    /// A monitor that didn't answer `ddcutil`.
    NoAnswer,
    /// Monitors, with `ddcutil` but no I2C bus it can use.
    NoI2c,
    /// An output with no display of its own, like bento's window when it runs nested.
    Virtual,
}

/// What the brightness row goes by of a display.
struct Wanted<'a> {
    connector: &'a str,
    model: &'a str,
    serial: Option<&'a str>,
}

impl<'a> Wanted<'a> {
    fn of(display: &'a Display) -> Self {
        Self {
            connector: &display.connector,
            model: &display.model,
            serial: display.serial.as_deref(),
        }
    }
}

/// A display the brightness service found.
struct Found {
    id: String,
    value: f64,
    model: Option<String>,
    serial: Option<String>,
}

impl From<bento_brightness::Display> for Found {
    fn from(display: bento_brightness::Display) -> Self {
        Self {
            id: display.id,
            value: display.value,
            model: display.model,
            serial: display.serial,
        }
    }
}

/// What there is to set brightness with.
#[derive(Clone, Copy)]
struct Means {
    /// The service is done looking for displays.
    detected: bool,
    ddcutil: bool,
    /// An I2C bus ddcutil can use.
    i2c: bool,
}

/// Whether a connector is a laptop's own panel, set by its backlight rather than over DDC/CI.
fn built_in(connector: &str) -> bool {
    ["eDP", "LVDS", "DSI"]
        .iter()
        .any(|kind| connector.starts_with(kind))
}

/// What the brightness row shows for `wanted`, given the displays the service found.
fn brightness_of(wanted: &Wanted, found: &[Found], means: Means) -> Brightness {
    let connector = wanted.connector;
    if is_virtual(connector) {
        return Brightness::Virtual;
    }
    // A backlight goes by its own name, which says nothing of the panel; the service gives the
    // one that sets it.
    let entry = if built_in(connector) {
        found.iter().find(|f| f.id.starts_with("backlight-"))
    } else {
        found.iter().find(|f| f.id == connector).or_else(|| {
            // One ddcutil didn't say the output of, like with NVIDIA's driver, goes by its model
            // and serial number, if no other one could be it.
            let same = |f: &&Found| {
                f.id.starts_with("i2c-")
                    && f.model.as_deref() == Some(wanted.model)
                    && (f.serial.is_none()
                        || wanted.serial.is_none()
                        || f.serial.as_deref() == wanted.serial)
            };
            let mut candidates = found.iter().filter(same);
            match (candidates.next(), candidates.next()) {
                (Some(one), None) => Some(one),
                _ => None,
            }
        })
    };
    match entry {
        Some(found) => Brightness::Set(found.id.clone(), found.value),
        None if !means.detected => Brightness::Checking,
        None if built_in(connector) => Brightness::NoBacklight,
        None if !means.ddcutil => Brightness::NeedsDdcutil,
        None if !means.i2c => Brightness::NoI2c,
        None => Brightness::NoAnswer,
    }
}

/// Whether a connector is an output with no display of its own: bento's window when it runs
/// nested, a virtual machine's, or one without a screen.
fn is_virtual(connector: &str) -> bool {
    [
        "winit",
        "Virtual",
        "HEADLESS",
        "headless",
        "Writeback",
        "WL-",
        "X11-",
    ]
    .iter()
    .any(|kind| connector.starts_with(kind))
}

/// Whether to look for the displays again: one has come that no display the service found is,
/// and that ddcutil could reach.
fn redetect_for(wanted: &[Wanted], found: &[Found], means: Means) -> bool {
    means.detected
        && wanted
            .iter()
            .any(|wanted| brightness_of(wanted, found, means) == Brightness::NoAnswer)
}

/// Whether ddcutil has an I2C bus it can use: a `/dev/i2c-*` this user may open. Without the
/// i2c-dev module there are none, and without access none opens.
fn i2c_reachable() -> bool {
    std::fs::read_dir("/dev")
        .map(|dir| {
            dir.flatten().any(|entry| {
                entry.file_name().to_string_lossy().starts_with("i2c-")
                    && std::fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(entry.path())
                        .is_ok()
            })
        })
        .unwrap_or(false)
}

/// The displays the brightness service found.
fn found(view: &View) -> Vec<Found> {
    view.brightness
        .displays()
        .into_iter()
        .map(Found::from)
        .collect()
}

/// What there is to set brightness with now.
fn means(view: &View) -> Means {
    Means {
        detected: view.brightness.detected(),
        ddcutil: glib::find_program_in_path("ddcutil").is_some(),
        i2c: i2c_reachable(),
    }
}

fn brightness_row(view: &Rc<View>, display: &Display) -> gtk::Widget {
    let state = brightness_of(&Wanted::of(display), &found(view), means(view));
    let row = adw::ActionRow::builder()
        .title("Brightness")
        .use_markup(false)
        .build();
    view.ctx.anchor("displays.brightness", &row);
    let (id, value) = match state {
        Brightness::Set(id, value) => (id, value),
        Brightness::Checking => {
            row.set_subtitle("Checking…");
            row.add_suffix(&adw::Spinner::new());
            return row.upcast();
        }
        other => {
            row.set_subtitle(match other {
                Brightness::NoBacklight => "The kernel shows no backlight for this panel.",
                Brightness::NeedsDdcutil => "Install ddcutil to set this display's brightness.",
                Brightness::NoI2c => {
                    "Monitors can't be reached: load the i2c-dev kernel module, and give yourself \
                     access to /dev/i2c-*."
                }
                Brightness::Virtual => "This display's brightness can't be set.",
                _ => {
                    "This display didn't answer over its cable. DDC/CI may be turned off in its \
                     own menu."
                }
            });
            row.add_css_class("dim-label");
            return row.upcast();
        }
    };
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0., 100., 1.);
    scale.set_value((value * 100.).round());
    scale.set_hexpand(true);
    scale.set_width_request(240);
    scale.set_valign(gtk::Align::Center);
    let weak = Rc::downgrade(view);
    let set_id = id.clone();
    let handler = scale.connect_value_changed(move |scale| {
        if let Some(view) = weak.upgrade() {
            view.brightness.set(&set_id, scale.value() / 100.);
        }
    });
    row.add_suffix(&scale);
    view.slider.replace(Some((id, scale, handler)));
    row.upcast()
}

/// The service found the displays, or one's brightness changed.
fn brightness_changed(view: &Rc<View>) {
    let moved = view.slider.borrow().as_ref().map(|(id, scale, handler)| {
        let Some(display) = view.brightness.displays().into_iter().find(|d| &d.id == id) else {
            return;
        };
        let value = (display.value * 100.).round();
        if (scale.value() - value).abs() >= 0.5 {
            scale.block_signal(handler);
            scale.set_value(value);
            scale.unblock_signal(handler);
        }
    });
    if moved.is_some() {
        return;
    }
    // No slider: the row says it's checking, or why it can't be set, and what the service found
    // may change that. Only the row is made again, so the page keeps its scroll.
    let Some((group, old, display)) = view.brightness_row.take() else {
        return;
    };
    group.remove(&old);
    let row = brightness_row(view, &display);
    group.add(&row);
    view.brightness_row.replace(Some((group, row, display)));
}

fn combo(title: &str, labels: &[String], selected: usize) -> adw::ComboRow {
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let row = adw::ComboRow::builder()
        .title(title)
        .model(&gtk::StringList::new(&labels))
        .build();
    row.set_selected(selected as u32);
    row
}

fn resolution_row(view: &Rc<View>, display: &Display, mode: Mode) -> adw::ComboRow {
    let sizes = resolutions(&display.modes);
    let labels: Vec<String> = sizes.iter().map(|(w, h)| format!("{w} × {h}")).collect();
    let current = sizes
        .iter()
        .position(|size| *size == (mode.width, mode.height))
        .unwrap_or(0);
    let row = combo("Resolution", &labels, current);
    view.ctx.anchor("displays.resolution", &row);
    let weak = Rc::downgrade(view);
    let display = display.clone();
    row.connect_selected_notify(move |row| {
        let Some(view) = weak.upgrade() else { return };
        let Some(&size) = sizes.get(row.selected() as usize) else {
            return;
        };
        let Some(new) = nearest_mode(&display.modes, size, mode.refresh_rate) else {
            return;
        };
        let text = mode_text(&new);
        edit_and_ask(&view, row, &display, "mode", move |block| {
            block.set(&["mode"], vec![Value::Str(text)]);
        });
    });
    row
}

fn refresh_row(view: &Rc<View>, display: &Display, mode: Mode) -> adw::ComboRow {
    let rates = refresh_rates(&display.modes, (mode.width, mode.height));
    let labels: Vec<String> = rates
        .iter()
        .map(|rate| format!("{:.2} Hz", f64::from(*rate) / 1000.))
        .collect();
    let current = rates
        .iter()
        .position(|rate| *rate == mode.refresh_rate)
        .unwrap_or(0);
    let row = combo("Refresh Rate", &labels, current);
    view.ctx.anchor("displays.refresh-rate", &row);
    let weak = Rc::downgrade(view);
    let display = display.clone();
    row.connect_selected_notify(move |row| {
        let Some(view) = weak.upgrade() else { return };
        let Some(&rate) = rates.get(row.selected() as usize) else {
            return;
        };
        let text = mode_text(&Mode {
            refresh_rate: rate,
            ..mode
        });
        edit_and_ask(&view, row, &display, "mode", move |block| {
            block.set(&["mode"], vec![Value::Str(text)]);
        });
    });
    row
}

fn scale_row(view: &Rc<View>, display: &Display, mode: Option<Mode>) -> adw::ComboRow {
    let scales = scales(mode, display.scale);
    let labels: Vec<String> = scales
        .iter()
        .map(|scale| format!("{}%", (scale * 100.).round()))
        .collect();
    let current = scales
        .iter()
        .position(|scale| (scale - display.scale).abs() < 0.001)
        .unwrap_or(0);
    let row = combo("Scale", &labels, current);
    view.ctx.anchor("displays.scale", &row);
    let weak = Rc::downgrade(view);
    let display = display.clone();
    row.connect_selected_notify(move |row| {
        let Some(view) = weak.upgrade() else { return };
        let Some(&scale) = scales.get(row.selected() as usize) else {
            return;
        };
        let value = if scale.fract() == 0. {
            Value::Int(scale as i64)
        } else {
            Value::Float(scale)
        };
        edit_and_ask(&view, row, &display, "scale", move |block| {
            block.set(&["scale"], vec![value]);
        });
    });
    row
}

fn orientation_row(view: &Rc<View>, display: &Display) -> adw::ComboRow {
    let options = orientations(display.transform);
    let labels: Vec<String> = options.iter().map(|(_, label)| label.to_string()).collect();
    let current = options
        .iter()
        .position(|(transform, _)| *transform == display.transform)
        .unwrap_or(0);
    let row = combo("Orientation", &labels, current);
    view.ctx.anchor("displays.orientation", &row);
    let weak = Rc::downgrade(view);
    let display = display.clone();
    row.connect_selected_notify(move |row| {
        let Some(view) = weak.upgrade() else { return };
        let Some(&(transform, _)) = options.get(row.selected() as usize) else {
            return;
        };
        let text = String::from(transform_text(transform));
        edit_and_ask(&view, row, &display, "transform", move |block| {
            block.set(&["transform"], vec![Value::Str(text)]);
        });
    });
    row
}

fn vrr_row(view: &Rc<View>, display: &Display) -> adw::ComboRow {
    let options = [
        (Vrr::Off, "Off"),
        (Vrr::On, "On"),
        (Vrr::OnDemand, "When Apps Ask"),
    ];
    let labels: Vec<String> = options.iter().map(|(_, label)| label.to_string()).collect();
    let current = options
        .iter()
        .position(|(vrr, _)| *vrr == display.vrr)
        .unwrap_or(0);
    let row = combo("Variable Refresh Rate", &labels, current);
    row.set_subtitle("Matches the refresh rate to what's shown, for smoother games and video");
    view.ctx.anchor("displays.vrr", &row);
    let ctx = view.ctx.clone();
    let display = display.clone();
    row.connect_selected_notify(move |row| {
        let Some(&(vrr, _)) = options.get(row.selected() as usize) else {
            return;
        };
        edit(&ctx, &display, "vrr", move |block| match vrr {
            Vrr::Off => {
                block.remove(&["variable-refresh-rate"]);
            }
            Vrr::On => block.set(&["variable-refresh-rate"], Vec::new()),
            Vrr::OnDemand => block.set_node(
                &["variable-refresh-rate"],
                Vec::new(),
                vec![(String::from("on-demand"), Value::Bool(true))],
            ),
        });
    });
    row
}

/// What isn't in the app yet.
fn advanced_group() -> gtk::Widget {
    let group = adw::PreferencesGroup::builder().title("Advanced").build();
    for title in ["Color Depth", "Background Color", "Hot Corners"] {
        let row = adw::ActionRow::builder().title(title).build();
        row.add_suffix(&page::planned_badge());
        group.add(&row);
    }
    group.upcast()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn a_dropped_display_snaps_beside_the_nearest_edge_and_lines_up() {
        let left = rect(0., 0., 2560., 1440.);
        // Dropped a little off to the right and below: beside it, tops lined up.
        assert_eq!(snap(rect(2600., 30., 1920., 1080.), &[left]), (2560., 0.));
        // Dropped overlapping its left side: to its left.
        assert_eq!(
            snap(rect(-1500., 200., 1920., 1080.), &[left]),
            (-1920., 200.)
        );
        // Below it, left edges lined up.
        assert_eq!(snap(rect(20., 1500., 1920., 1080.), &[left]), (0., 1440.));
        // Dropped far off to its right: beside it, still touching it.
        assert_eq!(
            snap(rect(4000., 900., 1920., 1080.), &[left]),
            (2560., 900.)
        );
    }

    #[test]
    fn a_dropped_display_doesnt_land_on_a_third() {
        let a = rect(0., 0., 1920., 1080.);
        let b = rect(1920., 0., 1920., 1080.);
        // Right of `a` is taken by `b`, so it goes to the right of `b`.
        let (x, y) = snap(rect(1900., 10., 1920., 1080.), &[a, b]);
        assert!(x == 3840. || y == 1080. || y == -1080., "{x}, {y}");
        let placed = rect(x, y, 1920., 1080.);
        assert!(!placed.overlaps(&a) && !placed.overlaps(&b));
    }

    fn monitor(name: &str, make: &str, model: &str, serial: Option<&str>) -> Monitor {
        let mode = |width, height, refresh_rate, preferred| Mode {
            width,
            height,
            refresh_rate,
            preferred,
        };
        Monitor {
            name: name.to_owned(),
            make: make.to_owned(),
            model: model.to_owned(),
            serial: serial.map(str::to_owned),
            physical_size: None,
            modes: vec![
                mode(3840, 2160, 60000, true),
                mode(1920, 1080, 60000, false),
                mode(1920, 1080, 144000, false),
            ],
            current_mode: Some(0),
            custom_mode: false,
            vrr_supported: false,
            vrr_enabled: false,
            max_bpc: None,
            enabled: true,
            position: Some(bento_ipc::Point { x: 0., y: 0. }),
            size: Some(bento_ipc::Size { w: 3840., h: 2160. }),
            scale: Some(1.),
            transform: Some(Transform::Normal),
            working_area: None,
            workspaces: Vec::new(),
            active_workspace: None,
            focused: false,
            current: false,
        }
    }

    #[test]
    fn identical_displays_without_serials_get_a_block_each() {
        let config = niri_config::Config::default();
        let mut displays = vec![
            Display::new(monitor("DP-1", "Dell", "U2720Q", None), &config),
            Display::new(monitor("DP-2", "Dell", "U2720Q", None), &config),
            Display::new(monitor("HDMI-A-1", "Dell", "U2720Q", Some("ABC")), &config),
        ];
        name_blocks(&mut displays);

        // Made, model and serial name both the first two, so each goes by its connector.
        assert_eq!(displays[0].block_arg, "DP-1");
        assert_eq!(displays[1].block_arg, "DP-2");
        assert!(!displays[1].matcher().matches("DP-1"));
        assert!(!displays[0].matcher().matches("Dell U2720Q Unknown"));
        // The third has a serial of its own.
        assert_eq!(displays[2].block_arg, "Dell U2720Q ABC");
        assert!(displays[2].matcher().matches("HDMI-A-1"));
    }

    #[test]
    fn the_block_bento_uses_can_be_in_an_included_file() {
        let root = std::env::temp_dir().join(format!("bento-displays-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("parts")).unwrap();
        let main = root.join("config.kdl");
        let write = |path: &Path, text: &str| std::fs::write(path, text).unwrap();
        write(
            &main,
            "include \"parts/outputs.kdl\"\noutput \"DP-1\" { scale 2; }\n",
        );
        write(
            &root.join("parts/outputs.kdl"),
            "include \"more.kdl\"\noutput \"DP-1\" { scale 1; }\n",
        );
        write(&root.join("parts/more.kdl"), "output \"DP-2\" { off; }\n");

        let config = niri_config::Config::default();
        let matcher = |name| Display::new(monitor(name, "Dell", "U2720Q", None), &config).matcher();
        // DP-1's first block is the included one, which bento uses: the later one in the config
        // doesn't count.
        assert_eq!(
            output_file(&main, &matcher("DP-1")),
            root.join("parts/outputs.kdl")
        );
        // An include's include is relative to its own folder.
        assert_eq!(
            output_file(&main, &matcher("DP-2")),
            root.join("parts/more.kdl")
        );
        // A display with no block gets one in the config.
        assert_eq!(output_file(&main, &matcher("HDMI-A-1")), main);

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_display_thats_off_shows_the_mode_the_config_asks_of_it() {
        let config = niri_config::Config::parse_mem(
            "output \"DP-1\" {\n    off\n    mode \"1920x1080@144\"\n}\n",
        )
        .unwrap();
        let mut off = monitor("DP-1", "Dell", "U2720Q", None);
        off.enabled = false;
        off.current_mode = None;
        let display = Display::new(off, &config);
        let mode = display.mode().unwrap();
        assert_eq!(
            (mode.width, mode.height, mode.refresh_rate),
            (1920, 1080, 144000)
        );
    }

    #[test]
    fn brightness_goes_by_connector_and_says_why_it_cant() {
        let found = |id: &str, value: f64, model: Option<&str>, serial: Option<&str>| Found {
            id: id.to_owned(),
            value,
            model: model.map(String::from),
            serial: serial.map(String::from),
        };
        let wanted = |connector| Wanted {
            connector,
            model: "Example 27Q",
            serial: None,
        };
        let all = Means {
            detected: true,
            ddcutil: true,
            i2c: true,
        };
        let list = vec![
            found("DP-2", 0.4, Some("Example 27Q"), None),
            found("backlight-intel_backlight", 0.7, None, None),
        ];
        assert_eq!(
            brightness_of(&wanted("DP-2"), &list, all),
            Brightness::Set(String::from("DP-2"), 0.4)
        );
        assert_eq!(
            brightness_of(&wanted("eDP-1"), &list, all),
            Brightness::Set(String::from("backlight-intel_backlight"), 0.7)
        );
        let looking = Means {
            detected: false,
            ..all
        };
        assert_eq!(
            brightness_of(&wanted("DP-3"), &[], looking),
            Brightness::Checking
        );
        let no_ddcutil = Means {
            ddcutil: false,
            ..all
        };
        assert_eq!(
            brightness_of(&wanted("DP-3"), &list, no_ddcutil),
            Brightness::NeedsDdcutil
        );
        assert_eq!(
            brightness_of(&wanted("DP-3"), &list, all),
            Brightness::NoAnswer
        );
        assert_eq!(
            brightness_of(&wanted("eDP-1"), &[], no_ddcutil),
            Brightness::NoBacklight
        );

        // ddcutil without a bus it can use says so, not that the monitor didn't answer.
        let no_i2c = Means { i2c: false, ..all };
        assert_eq!(
            brightness_of(&wanted("DP-3"), &[], no_i2c),
            Brightness::NoI2c
        );

        // An output with no display of its own.
        for connector in ["winit", "Virtual-1", "HEADLESS-1"] {
            assert_eq!(
                brightness_of(&wanted(connector), &[], all),
                Brightness::Virtual,
                "{connector}"
            );
        }

        // One ddcutil found without its output's name goes by its model and serial.
        let unnamed = vec![found("i2c-5", 0.3, Some("Example 27Q"), Some("S1"))];
        let hdmi = Wanted {
            connector: "HDMI-A-1",
            model: "Example 27Q",
            serial: Some("S1"),
        };
        assert_eq!(
            brightness_of(&hdmi, &unnamed, all),
            Brightness::Set(String::from("i2c-5"), 0.3)
        );
        let other = Wanted {
            serial: Some("S2"),
            ..hdmi
        };
        assert_eq!(brightness_of(&other, &unnamed, all), Brightness::NoAnswer);
        // Two of the same model with no serials can't be told apart.
        let twins = vec![
            found("i2c-5", 0.3, Some("Example 27Q"), None),
            found("i2c-6", 0.5, Some("Example 27Q"), None),
        ];
        let no_serial = Wanted {
            serial: None,
            ..hdmi
        };
        assert_eq!(brightness_of(&no_serial, &twins, all), Brightness::NoAnswer);
    }

    #[test]
    fn a_monitor_plugged_in_later_is_looked_for() {
        let all = Means {
            detected: true,
            ddcutil: true,
            i2c: true,
        };
        let found = vec![Found {
            id: String::from("DP-2"),
            value: 0.4,
            model: None,
            serial: None,
        }];
        let wanted = |connector| Wanted {
            connector,
            model: "Example 27Q",
            serial: None,
        };
        assert!(redetect_for(&[wanted("DP-2"), wanted("DP-3")], &found, all));
        assert!(!redetect_for(&[wanted("DP-2")], &found, all));
        // Not while it's looking, nor for what ddcutil can't reach anyway.
        let looking = Means {
            detected: false,
            ..all
        };
        assert!(!redetect_for(&[wanted("DP-3")], &found, looking));
        assert!(!redetect_for(
            &[wanted("winit"), wanted("eDP-1")],
            &found,
            all
        ));
    }

    #[test]
    fn brightness_can_be_searched_for() {
        let sections = super::super::sections();
        let entries = crate::search::index(&sections);
        assert!(
            crate::search::search(&entries, "brightness")
                .iter()
                .any(|hit| entries[hit.entry].anchor.as_deref() == Some("displays.brightness")),
            "searching brightness doesn't find the Displays row"
        );
    }

    #[test]
    fn modes_are_offered_largest_and_fastest_first() {
        let mode = |width, height, refresh_rate| Mode {
            width,
            height,
            refresh_rate,
            preferred: false,
        };
        let modes = [
            mode(1920, 1080, 60000),
            mode(2560, 1440, 59951),
            mode(2560, 1440, 179952),
            mode(1920, 1080, 144000),
        ];
        assert_eq!(resolutions(&modes), [(2560, 1440), (1920, 1080)]);
        assert_eq!(refresh_rates(&modes, (1920, 1080)), [144000, 60000]);
        assert_eq!(
            nearest_mode(&modes, (2560, 1440), 144000).map(|m| m.refresh_rate),
            Some(179952)
        );
        assert_eq!(mode_text(&modes[2]), "2560x1440@179.952");
    }
}
