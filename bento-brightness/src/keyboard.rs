//! How bright a keyboard's backlight is, and making it brighter or dimmer.
//!
//! The kernel shows a keyboard's backlight as an LED named `…kbd_backlight` under
//! `/sys/class/leds`, with a few levels, often only three, which logind sets for the session. A
//! keyboard lit in zones has one for each, so all there are count as one light, set together.
//!
//! Some laptops change it themselves, for a key the system never hears of. Where the kernel tells
//! of that, so does this.

use std::cell::{Cell, RefCell};
use std::io::{Read as _, Seek as _};
use std::os::fd::AsRawFd as _;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

/// How bright the keyboard's backlight is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyboardBacklight {
    /// Its level, 0 being off.
    pub level: u32,
    /// How many levels it has besides off.
    pub levels: u32,
}

impl KeyboardBacklight {
    /// How bright it is, from 0, off, to 1.
    pub fn value(self) -> f64 {
        f64::from(self.level) / f64::from(self.levels.max(1))
    }

    /// The level nearest to `value`, from 0 to 1.
    fn nearest(self, value: f64) -> u32 {
        (value.clamp(0., 1.) * f64::from(self.levels)).round() as u32
    }

    /// The level `by` brighter, from -1 to 1: with a step of 5% and three levels, a step is a
    /// level, since a smaller one would never get anywhere.
    fn stepped(self, by: f64) -> u32 {
        let levels = (by.abs() * f64::from(self.levels)).round().max(1.) as u32;
        if by > 0. {
            self.level.saturating_add(levels).min(self.levels)
        } else if by < 0. {
            self.level.saturating_sub(levels)
        } else {
            self.level
        }
    }
}

/// One of the kernel's LEDs that light a keyboard.
#[derive(Debug, Clone, PartialEq)]
struct Led {
    name: String,
    max: u32,
}

/// Hears an LED the keyboard's firmware changes, for as long as it's kept.
struct Watch(Option<glib::SourceId>);

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(source) = self.0.take() {
            source.remove();
        }
    }
}

pub struct KeyboardBacklightService {
    /// Where the kernel shows the LEDs.
    dir: PathBuf,
    /// The keyboard's LEDs. The first says how bright they are.
    leds: RefCell<Vec<Led>>,
    watches: RefCell<Vec<Watch>>,
    light: Cell<Option<KeyboardBacklight>>,
    /// The level it was last on at, to turn it back on to.
    on_at: Cell<Option<u32>>,
    /// While a level is on its way, the one to send after it, if any.
    setting: Cell<Option<Option<u32>>>,
    on_change: OnChange,
    on_firmware: OnFirmware,
}

type OnChange = Box<dyn Fn(Option<KeyboardBacklight>)>;
type OnFirmware = Box<dyn Fn(KeyboardBacklight)>;

impl KeyboardBacklightService {
    /// Looks for the keyboard's backlight. `on_change` hears how bright it is, or that there's
    /// none, now and as it changes, and `on_firmware` hears it when the keyboard changed it itself.
    pub fn start(
        on_change: impl Fn(Option<KeyboardBacklight>) + 'static,
        on_firmware: impl Fn(KeyboardBacklight) + 'static,
    ) -> Rc<Self> {
        let dir = PathBuf::from("/sys/class/leds");
        Self::start_in(dir, Box::new(on_change), Box::new(on_firmware))
    }

    fn start_in(dir: PathBuf, on_change: OnChange, on_firmware: OnFirmware) -> Rc<Self> {
        let this = Rc::new(Self {
            dir,
            leds: RefCell::default(),
            watches: RefCell::default(),
            light: Cell::new(None),
            on_at: Cell::new(None),
            setting: Cell::new(None),
            on_change,
            on_firmware,
        });
        this.look();
        (this.on_change)(this.light.get());
        this
    }

    /// How bright it is, as last read, if there's one.
    pub fn light(&self) -> Option<KeyboardBacklight> {
        self.light.get()
    }

    /// Looks for it again, since a keyboard can be plugged in, and reads how bright it is.
    pub fn refresh(self: &Rc<Self>) {
        let before = self.light.get();
        self.look();
        if self.light.get() != before {
            (self.on_change)(self.light.get());
        }
    }

    /// Sets it to `value`, from 0, off, to 1, or the level nearest to that.
    pub fn set(self: &Rc<Self>, value: f64) {
        if let Some(light) = self.light.get().filter(|_| value.is_finite()) {
            self.set_level(light.nearest(value));
        }
    }

    /// Makes it brighter by `by`, from -1 to 1, and by a level at least, from what it's at now, and
    /// gives what it's set to.
    pub fn step(self: &Rc<Self>, by: f64) -> Option<KeyboardBacklight> {
        self.refresh();
        self.set_level(self.light.get()?.stepped(by));
        self.light.get()
    }

    /// Turns it off if it's on, or back on, and gives what it's set to.
    pub fn toggle(self: &Rc<Self>) -> Option<KeyboardBacklight> {
        self.refresh();
        self.switch(self.light.get()?.level == 0);
        self.light.get()
    }

    /// Turns it off, or on as bright as it was last seen on, or fully if it never was.
    pub fn switch(self: &Rc<Self>, on: bool) {
        match self.light.get() {
            Some(_) if !on => self.set_level(0),
            Some(light) if light.level == 0 => {
                self.set_level(self.on_at.get().unwrap_or(light.levels).min(light.levels));
            }
            _ => (),
        }
    }

    /// Finds the LEDs and reads the first. One being set is at what it was asked to be.
    fn look(self: &Rc<Self>) {
        let leds = self.find();
        if *self.leds.borrow() != leds {
            let watches = leds.iter().map(|led| self.watch(&led.name)).collect();
            self.watches.replace(watches);
            self.leds.replace(leds);
        } else if self.setting.get().is_some() {
            return;
        }
        let light = self.leds.borrow().first().and_then(|led| {
            Some(KeyboardBacklight {
                level: self.read(&led.name, "brightness")?.min(led.max),
                levels: led.max,
            })
        });
        self.took(light);
    }

    fn took(&self, light: Option<KeyboardBacklight>) {
        self.light.set(light);
        if let Some(light) = light.filter(|light| light.level > 0) {
            self.on_at.set(Some(light.level));
        }
    }

    fn find(&self) -> Vec<Led> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut leds: Vec<Led> = entries
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| is_keyboards(name))
            .filter_map(|name| {
                let max = self.read(&name, "max_brightness").filter(|max| *max > 0)?;
                Some(Led { name, max })
            })
            .collect();
        leds.sort_by(|a, b| a.name.cmp(&b.name));
        leds
    }

    fn read(&self, led: &str, file: &str) -> Option<u32> {
        let text = std::fs::read_to_string(self.dir.join(led).join(file)).ok()?;
        text.trim().parse().ok()
    }

    /// Hears the keyboard change the LED itself, where its driver says.
    fn watch(self: &Rc<Self>, led: &str) -> Watch {
        let Ok(mut file) = std::fs::File::open(self.dir.join(led).join("brightness_hw_changed"))
        else {
            return Watch(None);
        };
        // The kernel wakes who read the file once it changes, until it's read again. Before the
        // first change there's nothing in it, which reads as an error.
        let mut read = move || {
            let _ = file.rewind();
            let _ = file.read(&mut [0; 16]);
            file.as_raw_fd()
        };
        let this: Weak<Self> = Rc::downgrade(self);
        let changed = glib::IOCondition::PRI | glib::IOCondition::ERR;
        let source = glib_unix::unix_fd_add_local(read(), changed, move |_, _| {
            read();
            let Some(this) = this.upgrade() else {
                return glib::ControlFlow::Break;
            };
            this.firmware_changed();
            glib::ControlFlow::Continue
        });
        Watch(Some(source))
    }

    /// The keyboard changed it itself. Each of its zones says so, and the first to is enough.
    fn firmware_changed(&self) {
        // What's being set here is on its way over it.
        if self.setting.get().is_some() {
            return;
        }
        let Some(led) = self.leds.borrow().first().cloned() else {
            return;
        };
        let Some(level) = self.read(&led.name, "brightness") else {
            return;
        };
        let light = KeyboardBacklight {
            level: level.min(led.max),
            levels: led.max,
        };
        if self.light.get() != Some(light) {
            self.took(Some(light));
            (self.on_change)(Some(light));
            (self.on_firmware)(light);
        }
    }

    /// Sets it to `level` of the first LED's, and the others to as much of theirs. It's at that
    /// from now on, so a slider being dragged stays under the pointer while the writes catch up.
    fn set_level(self: &Rc<Self>, level: u32) {
        let Some(light) = self.light.get() else {
            return;
        };
        if level == light.level {
            return;
        }
        let light = KeyboardBacklight { level, ..light };
        self.took(Some(light));
        (self.on_change)(Some(light));
        if self.setting.get().is_some() {
            self.setting.set(Some(Some(level)));
            return;
        }
        self.setting.set(Some(None));
        let this = self.clone();
        glib::spawn_future_local(async move {
            let mut value = light.value();
            loop {
                let leds = this.leds.borrow().clone();
                for led in leds {
                    let raw = (value * f64::from(led.max)).round() as u32;
                    this.write(&led.name, raw).await;
                }
                // The last of what was asked for meanwhile, if anything.
                match this.setting.replace(Some(None)).flatten() {
                    Some(level) => value = KeyboardBacklight { level, ..light }.value(),
                    None => break,
                }
            }
            this.setting.set(None);
        });
    }

    async fn write(&self, led: &str, raw: u32) {
        #[cfg(test)]
        {
            glib::timeout_future(std::time::Duration::from_millis(5)).await;
            std::fs::write(self.dir.join(led).join("brightness"), raw.to_string()).unwrap();
        }
        #[cfg(not(test))]
        crate::set_light("leds", led, raw).await;
    }
}

/// Whether the LED `name` lights a keyboard, like `tpacpi::kbd_backlight`, or a zone of one, like
/// `rgb:kbd_zoned_backlight-left`, as the kernel's `well-known-leds.txt` names them.
fn is_keyboards(name: &str) -> bool {
    let function = name.rsplit(':').next().unwrap_or(name);
    function.starts_with("kbd_backlight") || function.starts_with("kbd_zoned_backlight")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of LEDs, each its name, level and levels, gone when it's dropped.
    struct Leds(PathBuf);

    impl Leds {
        fn new(test: &str, leds: &[(&str, u32, u32)]) -> Self {
            let dir =
                std::env::temp_dir().join(format!("bento-leds-{test}-{}", std::process::id()));
            for (name, level, levels) in leds {
                let led = dir.join(name);
                std::fs::create_dir_all(&led).unwrap();
                std::fs::write(led.join("brightness"), format!("{level}\n")).unwrap();
                std::fs::write(led.join("max_brightness"), format!("{levels}\n")).unwrap();
            }
            Self(dir)
        }

        fn level(&self, name: &str) -> u32 {
            let text = std::fs::read_to_string(self.0.join(name).join("brightness")).unwrap();
            text.trim().parse().unwrap()
        }

        fn service(&self) -> Rc<KeyboardBacklightService> {
            KeyboardBacklightService::start_in(self.0.clone(), Box::new(|_| ()), Box::new(|_| ()))
        }
    }

    impl Drop for Leds {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Runs `test` with a main context of its own.
    fn on_a_context(test: impl FnOnce()) {
        glib::MainContext::new().with_thread_default(test).unwrap();
    }

    /// Runs what's queued until everything asked for is written.
    fn written(service: &KeyboardBacklightService) {
        let context = glib::MainContext::ref_thread_default();
        while service.setting.get().is_some() {
            context.iteration(true);
        }
    }

    #[test]
    fn a_step_is_a_level_at_least() {
        on_a_context(|| {
            let leds = Leds::new("step", &[("tpacpi::kbd_backlight", 0, 2)]);
            let service = leds.service();
            let levels = |by| service.step(by).unwrap().level;
            assert_eq!([levels(0.05), levels(0.05), levels(0.05)], [1, 2, 2]);
            written(&service);
            assert_eq!(leds.level("tpacpi::kbd_backlight"), 2);
            assert_eq!([levels(-0.05), levels(-0.05), levels(-0.05)], [1, 0, 0]);
            written(&service);
            assert_eq!(leds.level("tpacpi::kbd_backlight"), 0);

            // One with many levels goes by the step.
            let many = KeyboardBacklight {
                level: 100,
                levels: 255,
            };
            assert_eq!(many.stepped(0.05), 113);
        });
    }

    #[test]
    fn it_turns_back_on_as_bright_as_it_was() {
        on_a_context(|| {
            let leds = Leds::new("toggle", &[("asus::kbd_backlight", 1, 3)]);
            let service = leds.service();
            assert_eq!(service.toggle().unwrap().level, 0);
            assert_eq!(service.toggle().unwrap().level, 1);
            // Never seen on, it turns fully on.
            written(&service);
            std::fs::write(leds.0.join("asus::kbd_backlight/brightness"), "0").unwrap();
            assert_eq!(leds.service().toggle().unwrap().level, 3);
        });
    }

    #[test]
    fn a_keyboards_zones_are_set_together_and_other_leds_left_alone() {
        on_a_context(|| {
            let leds = Leds::new(
                "zones",
                &[
                    ("rgb:kbd_zoned_backlight-left", 0, 255),
                    ("rgb:kbd_zoned_backlight-right", 0, 255),
                    ("input3::capslock", 0, 1),
                ],
            );
            let service = leds.service();
            service.set(1.);
            written(&service);
            assert_eq!(leds.level("rgb:kbd_zoned_backlight-left"), 255);
            assert_eq!(leds.level("rgb:kbd_zoned_backlight-right"), 255);
            assert_eq!(leds.level("input3::capslock"), 0);

            let none = Leds::new("none", &[("input3::capslock", 0, 1)]);
            assert_eq!(none.service().light(), None);
            assert_eq!(none.service().step(0.05), None);
        });
    }
}
