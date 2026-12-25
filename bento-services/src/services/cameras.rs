//! The programs that have a camera open themselves, at `/dev/video*`, rather than through
//! PipeWire: found by the files each process has open.
//!
//! Having a camera open is as much as can be known: whether it's filming is the driver's to know.
//! A program that only looks what cameras there are has them open for a moment, so one counts once
//! it has had one open for longer.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

use super::processes::{program_name, PIPEWIRE};

/// How long a program has a camera open before it counts.
const HELD: Duration = Duration::from_millis(700);

/// A process with a camera open.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Holder {
    pub pid: i32,
    /// The camera's name.
    pub camera: String,
}

/// Where the kernel and udev say what there is.
struct Paths {
    dev: PathBuf,
    proc: PathBuf,
    sys: PathBuf,
    udev: PathBuf,
}

impl Default for Paths {
    fn default() -> Self {
        Self {
            dev: "/dev".into(),
            proc: "/proc".into(),
            sys: "/sys/class/video4linux".into(),
            udev: "/run/udev/data".into(),
        }
    }
}

impl Paths {
    /// The cameras' devices, each with its camera's name.
    fn cameras(&self) -> Vec<(PathBuf, String)> {
        let Ok(devices) = std::fs::read_dir(&self.sys) else {
            return Vec::new();
        };
        let mut cameras: Vec<_> = devices
            .flatten()
            .filter_map(|device| {
                let node = device.file_name().into_string().ok()?;
                let name = self.camera(&device.path())?;
                node.starts_with("video")
                    .then(|| (self.dev.join(node), name))
            })
            .collect();
        cameras.sort();
        cameras
    }

    /// The name of the camera at `device`, or nothing for a device that isn't one: a video decoder,
    /// which browsers have open to play videos, or a camera that a program makes, whose own
    /// program has it open too, and shows as using the real one.
    fn camera(&self, device: &Path) -> Option<String> {
        let real = std::fs::canonicalize(device).ok()?;
        if real.components().any(|part| part.as_os_str() == "virtual") {
            return None;
        }
        let number = std::fs::read_to_string(device.join("dev")).ok()?;
        let udev = self.udev.join(format!("c{}", number.trim()));
        // Without udev's word for it, it's taken as a camera.
        let captures = std::fs::read_to_string(udev).map_or(true, |data| {
            let mut lines = data.lines();
            lines
                .find_map(|line| line.strip_prefix("E:ID_V4L_CAPABILITIES="))
                .is_none_or(|capabilities| capabilities.split(':').any(|one| one == "capture"))
        });
        if !captures {
            return None;
        }
        let name = std::fs::read_to_string(device.join("name")).unwrap_or_default();
        Some(short_name(name.trim()))
    }

    /// The processes that have one of `cameras` open, of those that can be looked at: the user's
    /// own.
    fn holders(&self, cameras: &[(PathBuf, String)]) -> BTreeSet<Holder> {
        let mut holders = BTreeSet::new();
        if cameras.is_empty() {
            return holders;
        }
        let processes = std::fs::read_dir(&self.proc).into_iter().flatten();
        for process in processes.flatten() {
            let Some(pid) = process
                .file_name()
                .to_str()
                .and_then(|pid| pid.parse().ok())
            else {
                continue;
            };
            let Ok(files) = std::fs::read_dir(process.path().join("fd")) else {
                continue;
            };
            for file in files.flatten() {
                let Ok(path) = std::fs::read_link(file.path()) else {
                    continue;
                };
                if let Some((_, camera)) = cameras.iter().find(|(device, _)| *device == path) {
                    holders.insert(Holder {
                        pid,
                        camera: camera.clone(),
                    });
                }
            }
        }
        holders
    }
}

/// A camera's name, once: drivers say some twice, like "Integrated Camera: Integrated C".
fn short_name(name: &str) -> String {
    match name.split_once(": ") {
        Some((first, rest)) if first.starts_with(rest) || rest.starts_with(first) => first,
        _ if name.is_empty() => "Camera",
        _ => name,
    }
    .to_owned()
}

/// Watches who has a camera open.
pub struct CameraWatch {
    paths: Paths,
    inotify: Option<OwnedFd>,
    /// Who had one open when it was last looked at.
    seen: RefCell<BTreeSet<Holder>>,
    /// Those who have had one open for long enough.
    holders: RefCell<BTreeSet<Holder>>,
    /// Whether a look is on its way.
    looking: Cell<bool>,
    on_change: Box<dyn Fn()>,
}

impl CameraWatch {
    pub fn start(on_change: impl Fn() + 'static) -> Rc<Self> {
        let paths = Paths::default();
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        let inotify = (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) });
        let this = Rc::new(Self {
            paths,
            inotify,
            seen: RefCell::default(),
            holders: RefCell::default(),
            looking: Cell::new(false),
            on_change: Box::new(on_change),
        });
        if let Some(inotify) = &this.inotify {
            // Cameras plugged in, which are watched as they come.
            this.watch(&this.paths.dev, libc::IN_CREATE | libc::IN_ATTRIB);
            let weak = Rc::downgrade(&this);
            let condition = glib::IOCondition::IN;
            glib_unix::unix_fd_add_local(inotify.as_raw_fd(), condition, move |_, _| {
                let Some(this) = weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                if this.drain() {
                    this.look_soon();
                }
                glib::ControlFlow::Continue
            });
            this.look();
        }
        this
    }

    pub fn holders(&self) -> Vec<Holder> {
        self.holders.borrow().iter().cloned().collect()
    }

    fn watch(&self, path: &Path, events: u32) {
        let Some(inotify) = &self.inotify else {
            return;
        };
        let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
            return;
        };
        // One watched already stays as it is.
        unsafe {
            libc::inotify_add_watch(inotify.as_raw_fd(), path.as_ptr(), events);
        }
    }

    /// Reads the events there are. Gives whether any is of a video device: other devices come and
    /// go in `/dev` too.
    fn drain(&self) -> bool {
        let Some(inotify) = &self.inotify else {
            return false;
        };
        const HEADER: usize = std::mem::size_of::<libc::inotify_event>();
        let mut any = false;
        let mut buffer = [0u8; 4096];
        loop {
            let read = unsafe {
                libc::read(
                    inotify.as_raw_fd(),
                    buffer.as_mut_ptr().cast(),
                    buffer.len(),
                )
            };
            let Some(read) = usize::try_from(read).ok().filter(|read| *read > 0) else {
                return any;
            };
            let mut at = 0;
            while at + HEADER <= read {
                // Its last field is how long the name after it is; a camera's own events have none.
                let length = buffer[at + HEADER - 4..at + HEADER].try_into().unwrap();
                let length = u32::from_ne_bytes(length) as usize;
                let name = &buffer[at + HEADER..(at + HEADER + length).min(read)];
                any |= length == 0 || name.starts_with(b"video");
                at += HEADER + length;
            }
        }
    }

    fn look_soon(self: &Rc<Self>) {
        if self.looking.replace(true) {
            return;
        }
        let weak: Weak<Self> = Rc::downgrade(self);
        glib::timeout_add_local_once(HELD, move || {
            if let Some(this) = weak.upgrade() {
                this.looking.set(false);
                this.look();
            }
        });
    }

    fn look(self: &Rc<Self>) {
        let cameras = self.paths.cameras();
        for (device, _) in &cameras {
            self.watch(device, libc::IN_OPEN | libc::IN_CLOSE);
        }
        let mut now = self.paths.holders(&cameras);
        // PipeWire's own have cameras open for others, whom its graph says.
        now.retain(|holder| {
            program_name(holder.pid).is_none_or(|name| !PIPEWIRE.contains(&name.as_str()))
        });
        let seen = self.seen.replace(now.clone());
        // One that wasn't there before counts if it still is in a moment.
        if !now.is_subset(&seen) {
            self.look_soon();
        }
        let held: BTreeSet<Holder> = now.intersection(&seen).cloned().collect();
        if self.holders.replace(held.clone()) != held {
            (self.on_change)();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn a_name_said_twice_is_said_once() {
        assert_eq!(
            short_name("Integrated Camera: Integrated C"),
            "Integrated Camera"
        );
        assert_eq!(short_name("Lumen: Front"), "Lumen: Front");
        assert_eq!(short_name("Lumen Webcam"), "Lumen Webcam");
        assert_eq!(short_name(""), "Camera");
    }

    #[test]
    fn only_what_has_a_real_camera_open_uses_one() {
        let root = std::env::temp_dir().join(format!("bento-cameras-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths {
            dev: root.join("dev"),
            proc: root.join("proc"),
            sys: root.join("class"),
            udev: root.join("udev"),
        };
        for dir in [&paths.sys, &paths.udev] {
            std::fs::create_dir_all(dir).unwrap();
        }
        // A camera, a decoder, and a camera a program makes.
        for (node, bus, name, capabilities) in [
            ("video0", "pci", "Lumen Webcam: Lumen Webcam", ":capture:"),
            ("video1", "platform", "decoder", ":"),
            ("video2", "virtual", "Made Up", ":capture:"),
        ] {
            let device = root.join("devices").join(bus).join(node);
            std::fs::create_dir_all(&device).unwrap();
            let number = format!("81:{}", &node[5..]);
            std::fs::write(device.join("dev"), format!("{number}\n")).unwrap();
            std::fs::write(device.join("name"), format!("{name}\n")).unwrap();
            let udev = format!("N:{node}\nE:ID_V4L_CAPABILITIES={capabilities}\n");
            std::fs::write(paths.udev.join(format!("c{number}")), udev).unwrap();
            symlink(&device, paths.sys.join(node)).unwrap();
        }
        for (pid, open) in [(40, "video0"), (41, "video1"), (42, "video2"), (43, "null")] {
            let fd = paths.proc.join(pid.to_string()).join("fd");
            std::fs::create_dir_all(&fd).unwrap();
            symlink(paths.dev.join(open), fd.join("3")).unwrap();
            // The same open twice is one use.
            symlink(paths.dev.join(open), fd.join("4")).unwrap();
        }
        std::fs::create_dir_all(paths.proc.join("self")).unwrap();

        let cameras = paths.cameras();
        assert_eq!(cameras.len(), 1, "{cameras:?}");
        let holders: Vec<Holder> = paths.holders(&cameras).into_iter().collect();
        assert_eq!(
            holders,
            [Holder {
                pid: 40,
                camera: "Lumen Webcam".into()
            }]
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
