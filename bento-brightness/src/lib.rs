//! How bright the displays are, and making them brighter or dimmer.
//!
//! A laptop's own panel has a backlight the kernel shows under `/sys/class/backlight`, which
//! logind sets for the session. A monitor is asked over its cable, by DDC/CI, with `ddcutil`:
//! each ask takes a moment, so they run one at a time for a display, and only the last of the
//! values asked for while one runs is sent after it.
//!
//! [`keyboard`] is the same for a keyboard's backlight.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use gio::prelude::*;
use gio::{BusType, DBusCallFlags};

pub mod keyboard;

/// A display whose brightness can be set.
#[derive(Debug, Clone, PartialEq)]
pub struct Display {
    /// The output's name, like `DP-2`, where it's known, or the backlight's.
    pub id: String,
    /// What to call it for the user.
    pub label: String,
    /// From 0 to 1.
    pub value: f64,
    /// A monitor's model and serial number, as it says over DDC/CI, to tell which output it is
    /// where ddcutil doesn't say.
    pub model: Option<String>,
    pub serial: Option<String>,
    how: How,
    max: u32,
}

#[derive(Debug, Clone, PartialEq)]
enum How {
    /// A backlight, by its name in `/sys/class/backlight`.
    Backlight(String),
    /// A monitor, by its I2C bus.
    Ddc(u32),
    /// For tests: a display whose writes take a moment and whose reading, this raw value, takes a
    /// little longer.
    #[cfg(test)]
    Fake(u32),
}

pub struct BrightnessService {
    displays: RefCell<Vec<Display>>,
    /// Whether the displays have been looked for yet.
    detected: Cell<bool>,
    detecting: Cell<bool>,
    /// The displays being set, each with the value to send once the one on its way is there.
    setting: RefCell<HashMap<String, Option<f64>>>,
    /// How many times each display has been set, so a reading started before a set is dropped.
    sets: RefCell<HashMap<String, u64>>,
    on_change: OnChange,
}

/// What hears the displays when they change.
type OnChange = Box<dyn Fn(&[Display])>;

impl BrightnessService {
    pub fn start(on_change: impl Fn(&[Display]) + 'static) -> Rc<Self> {
        let this = Rc::new(Self {
            displays: RefCell::default(),
            detected: Cell::new(false),
            detecting: Cell::new(false),
            setting: RefCell::default(),
            sets: RefCell::default(),
            on_change: Box::new(on_change),
        });
        this.detect();
        this
    }

    /// Finds the displays and reads how bright each is: when it starts, and again when a monitor is
    /// plugged in. Until it's done, [`detected`](Self::detected) is false.
    pub fn detect(self: &Rc<Self>) {
        if self.detecting.replace(true) {
            return;
        }
        if self.detected.replace(false) {
            self.notify();
        }
        let this = self.clone();
        glib::spawn_future_local(async move {
            let mut displays = backlights();
            if let Some(found) = run(&["ddcutil", "detect", "--brief"]).await {
                for (bus, connector, model, serial) in parse_detect(&found) {
                    let bus_arg = bus.to_string();
                    let read = ["ddcutil", "getvcp", "10", "--brief", "--bus", &bus_arg];
                    let Some((current, max)) = run(&read).await.as_deref().and_then(parse_vcp)
                    else {
                        continue;
                    };
                    displays.push(Display {
                        id: connector.unwrap_or_else(|| format!("i2c-{bus}")),
                        label: model.clone().unwrap_or_else(|| String::from("Monitor")),
                        value: f64::from(current) / f64::from(max),
                        model,
                        serial,
                        how: How::Ddc(bus),
                        max,
                    });
                }
            }
            *this.displays.borrow_mut() = displays;
            this.detected.set(true);
            this.detecting.set(false);
            this.notify();
        });
    }

    /// The displays whose brightness can be set, as last read.
    pub fn displays(&self) -> Vec<Display> {
        self.displays.borrow().clone()
    }

    /// Whether the displays have been looked for, so that one missing from
    /// [`displays`](Self::displays) can't be set rather than not found yet.
    pub fn detected(&self) -> bool {
        self.detected.get()
    }

    /// Reads how bright each display is again, since a monitor's own buttons change it too.
    pub fn refresh(self: &Rc<Self>) {
        let this = self.clone();
        glib::spawn_future_local(async move {
            let displays = this.displays.borrow().clone();
            for display in displays {
                // One that's being set is where it was asked to be.
                if this.setting.borrow().contains_key(&display.id) {
                    continue;
                }
                let sets = this.sets_of(&display.id);
                let value = match &display.how {
                    #[cfg(test)]
                    How::Fake(reading) => {
                        glib::timeout_future(std::time::Duration::from_millis(30)).await;
                        Some((*reading, display.max))
                    }
                    How::Backlight(name) => read_backlight(name),
                    How::Ddc(bus) => {
                        let bus = bus.to_string();
                        run(&["ddcutil", "getvcp", "10", "--brief", "--bus", &bus])
                            .await
                            .as_deref()
                            .and_then(parse_vcp)
                    }
                };
                // A set while it was read is newer than the reading.
                if this.sets_of(&display.id) != sets {
                    continue;
                }
                if let Some((now, max)) = value {
                    this.took(&display.id, f64::from(now) / f64::from(max.max(1)));
                }
            }
        });
    }

    /// Makes the display `id` brighter or dimmer by `by`, from what it's at now, and gives what
    /// it's set to. A backlight is read again first, since something else may have set it, like
    /// Settings or another program, unless a value set here is still on its way.
    pub fn step(self: &Rc<Self>, id: &str, by: f64) -> Option<f64> {
        let display = self
            .displays
            .borrow()
            .iter()
            .find(|d| d.id == id)
            .cloned()?;
        let mut now = display.value;
        if let How::Backlight(name) = &display.how {
            if !self.setting.borrow().contains_key(id) {
                if let Some((raw, max)) = read_backlight(name) {
                    now = f64::from(raw) / f64::from(max);
                }
            }
        }
        let value = (now + by).clamp(0., 1.);
        self.set(id, value);
        Some(value)
    }

    /// Sets the display `id` to `value`, from 0 to 1.
    pub fn set(self: &Rc<Self>, id: &str, value: f64) {
        let value = if value.is_finite() {
            value.clamp(0., 1.)
        } else {
            return;
        };
        let Some(display) = self.displays.borrow().iter().find(|d| d.id == id).cloned() else {
            return;
        };
        *self.sets.borrow_mut().entry(id.to_owned()).or_default() += 1;
        // It's at what was asked for from now on: a slider being dragged stays under the pointer
        // while the writes on the way catch up, rather than going back to each as it lands.
        self.took(id, value);
        if let Some(waiting) = self.setting.borrow_mut().get_mut(id) {
            *waiting = Some(value);
            return;
        }
        self.setting.borrow_mut().insert(id.to_owned(), None);
        let this = self.clone();
        glib::spawn_future_local(async move {
            let mut value = value;
            loop {
                let raw = (value * f64::from(display.max)).round() as u32;
                match &display.how {
                    #[cfg(test)]
                    How::Fake(_) => {
                        let _ = raw;
                        glib::timeout_future(std::time::Duration::from_millis(5)).await;
                    }
                    How::Backlight(name) => set_light("backlight", name, raw).await,
                    How::Ddc(bus) => {
                        let (bus, raw) = (bus.to_string(), raw.to_string());
                        let set = ["ddcutil", "setvcp", "10", &raw, "--bus", &bus, "--noverify"];
                        run(&set).await;
                    }
                }
                // The last of what was asked for meanwhile, if anything.
                let next = this
                    .setting
                    .borrow_mut()
                    .get_mut(&display.id)
                    .and_then(Option::take);
                match next {
                    Some(next) => value = next,
                    None => break,
                }
            }
            this.setting.borrow_mut().remove(&display.id);
        });
    }

    fn sets_of(&self, id: &str) -> u64 {
        self.sets.borrow().get(id).copied().unwrap_or(0)
    }

    /// The display `id` is at `value` now.
    fn took(&self, id: &str, value: f64) {
        let changed = {
            let mut displays = self.displays.borrow_mut();
            let Some(display) = displays.iter_mut().find(|d| d.id == id) else {
                return;
            };
            let changed = (display.value - value).abs() > 1e-6;
            display.value = value;
            changed
        };
        if changed {
            self.notify();
        }
    }

    fn notify(&self) {
        (self.on_change)(&self.displays.borrow());
    }
}

/// Runs a program and gives what it printed, if it ran and succeeded.
async fn run(command: &[&str]) -> Option<String> {
    let flags = gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE;
    let args: Vec<&std::ffi::OsStr> = command.iter().map(std::ffi::OsStr::new).collect();
    let process = gio::Subprocess::newv(&args, flags).ok()?;
    let (out, _) = process.communicate_utf8_future(None).await.ok()?;
    process
        .is_successful()
        .then(|| out.unwrap_or_default().to_string())
}

/// The monitors `ddcutil detect --brief` found: each one's I2C bus, its output's name where it
/// says, and what it's called.
/// A monitor ddcutil found: its I2C bus, its output's name, its model and its serial number.
type Detected = (u32, Option<String>, Option<String>, Option<String>);

fn parse_detect(text: &str) -> Vec<Detected> {
    type Found = (Option<u32>, Option<String>, Option<String>, Option<String>);
    let mut found = Vec::new();
    let mut current: Option<Found> = None;
    let mut push = |display: Option<Found>| {
        if let Some((Some(bus), connector, model, serial)) = display {
            found.push((bus, connector, model, serial));
        }
    };
    for line in text.lines() {
        let trimmed = line.trim();
        // A display that answers starts a block; one that doesn't is "Invalid display".
        if !line.starts_with(char::is_whitespace) {
            push(current.take());
            if trimmed.starts_with("Display ") {
                current = Some((None, None, None, None));
            }
            continue;
        }
        let Some(display) = current.as_mut() else {
            continue;
        };
        if let Some(bus) = trimmed.strip_prefix("I2C bus:") {
            display.0 = bus.trim().rsplit('-').next().and_then(|n| n.parse().ok());
        } else if let Some(connector) = trimmed.strip_prefix("DRM connector:") {
            // `card1-DP-2` is output `DP-2`.
            let connector = connector.trim();
            display.1 = connector
                .split_once('-')
                .map(|(_, name)| name.to_owned())
                .filter(|name| !name.is_empty());
        } else if let Some(monitor) = trimmed.strip_prefix("Monitor:") {
            // Maker, model and serial number, between colons.
            let mut parts = monitor.trim().split(':');
            let words = |part: Option<&str>| {
                part.map(str::trim)
                    .filter(|word| !word.is_empty())
                    .map(String::from)
            };
            let _maker = parts.next();
            display.2 = words(parts.next());
            display.3 = words(parts.next());
        }
    }
    push(current.take());
    found
}

/// The current and the largest value in `ddcutil getvcp --brief`'s `VCP 10 C 35 100`.
fn parse_vcp(text: &str) -> Option<(u32, u32)> {
    let mut words = text.split_whitespace();
    if words.next()? != "VCP" {
        return None;
    }
    let (_code, _kind) = (words.next()?, words.next()?);
    let current = words.next()?.parse().ok()?;
    let max: u32 = words.next()?.parse().ok()?;
    (max > 0).then_some((current, max))
}

/// Whether a connector is a laptop's own panel, set by its backlight rather than over DDC/CI.
pub fn built_in(connector: &str) -> bool {
    ["eDP", "LVDS", "DSI"]
        .iter()
        .any(|kind| connector.starts_with(kind))
}

/// Which of `displays`, each its id, model and serial number, sets the brightness of the output
/// `connector`, with `model` and `serial`. A laptop's panel goes by its backlight, whose name says
/// nothing of the panel. A monitor goes by its connector, or, where ddcutil didn't say the output,
/// like with NVIDIA's driver, by its model and serial number, if no other one could be it.
pub fn display_for<'a>(
    connector: &str,
    model: Option<&str>,
    serial: Option<&str>,
    displays: impl IntoIterator<Item = (&'a str, Option<&'a str>, Option<&'a str>)>,
) -> Option<usize> {
    let displays: Vec<_> = displays.into_iter().collect();
    if built_in(connector) {
        return displays
            .iter()
            .position(|(id, ..)| id.starts_with("backlight-"));
    }
    if let Some(index) = displays.iter().position(|(id, ..)| *id == connector) {
        return Some(index);
    }
    let same = |(id, found_model, found_serial): &(&str, Option<&str>, Option<&str>)| {
        id.starts_with("i2c-")
            && model.is_some()
            && *found_model == model
            && (found_serial.is_none() || serial.is_none() || *found_serial == serial)
    };
    let mut candidates = (0..displays.len()).filter(|&i| same(&displays[i]));
    match (candidates.next(), candidates.next()) {
        (Some(one), None) => Some(one),
        _ => None,
    }
}

fn backlight_dir() -> PathBuf {
    PathBuf::from("/sys/class/backlight")
}

fn read_backlight(name: &str) -> Option<(u32, u32)> {
    let read = |file: &str| -> Option<u32> {
        std::fs::read_to_string(backlight_dir().join(name).join(file))
            .ok()?
            .trim()
            .parse()
            .ok()
    };
    let max = read("max_brightness")?;
    (max > 0).then_some((read("brightness")?, max))
}

/// Which of the backlights the kernel shows, by name and type, set the panel.
/// One panel can show up as several, like `acpi_video0` and `intel_backlight`, so one is chosen,
/// the way logind and GNOME do: the firmware's, then the platform's, then the raw one.
fn chosen_backlights(found: &[(String, String)]) -> Vec<String> {
    let rank = |kind: &str| match kind {
        "firmware" => 0,
        "platform" => 1,
        _ => 2,
    };
    found
        .iter()
        .min_by_key(|(_, kind)| rank(kind))
        .map(|(name, _)| name.clone())
        .into_iter()
        .collect()
}

/// The backlights the kernel shows.
fn backlights() -> Vec<Display> {
    let Ok(entries) = std::fs::read_dir(backlight_dir()) else {
        return Vec::new();
    };
    let mut found: Vec<(String, String)> = entries
        .flatten()
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let kind = std::fs::read_to_string(entry.path().join("type")).unwrap_or_default();
            (name, kind.trim().to_owned())
        })
        .collect();
    found.sort();
    chosen_backlights(&found)
        .into_iter()
        .filter_map(|name| {
            let (now, max) = read_backlight(&name)?;
            Some(Display {
                id: format!("backlight-{name}"),
                label: String::from("Built-in display"),
                value: f64::from(now) / f64::from(max),
                model: None,
                serial: None,
                how: How::Backlight(name),
                max,
            })
        })
        .collect()
}

/// Sets the light `name` of `/sys/class/{class}`, a display's in `backlight` or a keyboard's in
/// `leds`, through logind, which lets the session's user do it.
async fn set_light(class: &str, name: &str, value: u32) {
    let bus = match gio::bus_get_future(BusType::System).await {
        Ok(bus) => bus,
        Err(err) => {
            eprintln!("Couldn't connect to the system bus: {err}");
            return;
        }
    };
    let reply = bus
        .call_future(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1/session/auto",
            "org.freedesktop.login1.Session",
            "SetBrightness",
            Some(&(class, name, value).to_variant()),
            None,
            DBusCallFlags::NONE,
            -1,
        )
        .await;
    if let Err(err) = reply {
        eprintln!("Couldn't set the light {name}: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A service with one fake display at 40 of 100, and what it's said since.
    fn fake() -> (Rc<BrightnessService>, Rc<RefCell<Vec<f64>>>) {
        let heard: Rc<RefCell<Vec<f64>>> = Rc::default();
        let said = heard.clone();
        let service = Rc::new(BrightnessService {
            displays: RefCell::new(vec![Display {
                id: String::from("DP-2"),
                label: String::from("Monitor"),
                value: 0.4,
                model: None,
                serial: None,
                how: How::Fake(40),
                max: 100,
            }]),
            detected: Cell::new(true),
            detecting: Cell::new(false),
            setting: RefCell::default(),
            sets: RefCell::default(),
            on_change: Box::new(move |displays| said.borrow_mut().push(displays[0].value)),
        });
        (service, heard)
    }

    /// Runs what's queued on this thread's main context for a while.
    fn run_for(millis: u64) {
        let until = std::time::Instant::now() + std::time::Duration::from_millis(millis);
        let context = glib::MainContext::ref_thread_default();
        while std::time::Instant::now() < until {
            context.iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[test]
    fn a_write_finishing_doesnt_take_the_value_back_from_a_newer_one() {
        glib::MainContext::new()
            .with_thread_default(|| {
                let (service, heard) = fake();
                // A drag: the first value goes out, and the next waits for it.
                service.set("DP-2", 0.41);
                service.set("DP-2", 0.7);
                let asked_last = heard.borrow().len();
                run_for(100);
                assert_eq!(service.displays()[0].value, 0.7);
                assert!(
                    heard.borrow()[asked_last..]
                        .iter()
                        .all(|value| *value == 0.7),
                    "said {:?} after 0.7 was asked for",
                    heard.borrow()
                );
                assert_eq!(heard.borrow().last(), Some(&0.7));
            })
            .unwrap();
    }

    #[test]
    fn a_reading_started_before_a_write_doesnt_replace_it() {
        glib::MainContext::new()
            .with_thread_default(|| {
                let (service, _) = fake();
                // The reading, 40, takes longer than the write.
                service.refresh();
                run_for(1);
                service.set("DP-2", 0.7);
                run_for(100);
                assert_eq!(service.displays()[0].value, 0.7);
            })
            .unwrap();
    }

    #[test]
    fn of_a_panels_backlights_the_firmwares_is_used() {
        let found = |list: &[(&str, &str)]| -> Vec<(String, String)> {
            list.iter()
                .map(|(name, kind)| ((*name).to_owned(), (*kind).to_owned()))
                .collect()
        };
        assert_eq!(
            chosen_backlights(&found(&[
                ("acpi_video0", "firmware"),
                ("intel_backlight", "raw")
            ])),
            [String::from("acpi_video0")]
        );
        assert_eq!(
            chosen_backlights(&found(&[
                ("amdgpu_bl1", "raw"),
                ("dell_backlight", "platform")
            ])),
            [String::from("dell_backlight")]
        );
        assert_eq!(
            chosen_backlights(&found(&[("intel_backlight", "raw")])),
            [String::from("intel_backlight")]
        );
        assert!(chosen_backlights(&[]).is_empty());
    }

    #[test]
    fn it_reads_the_monitors_ddcutil_finds() {
        let text = "\
Display 1
   I2C bus:          /dev/i2c-7
   DRM connector:    card1-DP-2
   drm_connector_id: 520
   Monitor:          ACM:Example 27Q:

Invalid display
   I2C bus:          /dev/i2c-3
   DRM connector:    card1-eDP-1
   Monitor:          AAA:Panel:

Display 2
   I2C bus:          /dev/i2c-8
   Monitor:          BBB:Other 24:SERIAL123
";
        assert_eq!(
            parse_detect(text),
            vec![
                (
                    7,
                    Some(String::from("DP-2")),
                    Some(String::from("Example 27Q")),
                    None
                ),
                (
                    8,
                    None,
                    Some(String::from("Other 24")),
                    Some(String::from("SERIAL123"))
                ),
            ]
        );
    }

    #[test]
    fn it_reads_a_brightness_and_its_largest() {
        assert_eq!(parse_vcp("VCP 10 C 35 100\n"), Some((35, 100)));
        assert_eq!(parse_vcp("VCP 10 ERR\n"), None);
        assert_eq!(parse_vcp(""), None);
    }
}
