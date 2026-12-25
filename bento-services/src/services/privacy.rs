//! What's using the screen, the microphones and the cameras: each app or program, with what it
//! uses and since when, and stopping it.
//!
//! - The screen: bento says its screencasts, and PipeWire's graph what takes those that are
//!   PipeWire's.
//! - The microphones: the apps recording, as the sound server says them.
//! - The cameras: what takes PipeWire's, as its graph says, and what has one open itself.
//!
//! Each stops in the lightest way there is: a screencast through bento, a recording by muting it,
//! a camera that's PipeWire's by taking the app's stream away, and otherwise by ending the process.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bento_privacy::{History, Now, BEAT};
use serde_json::{json, Value};

use super::cameras::{CameraWatch, Holder};
use super::devices::{DeviceService, Kind as DeviceKind, Stream};
use super::graph::{Client, GraphWatch};
use super::processes::{program_name, App, Process, PIPEWIRE};

/// How long a screencast is without anyone known to take it before it shows as an unknown app's:
/// its link comes a moment after it, and the graph a moment after this program starts.
const UNKNOWN_AFTER: Duration = Duration::from_secs(2);

/// How long after this program starts what went on as the last one ended has to show again.
const GOES_ON_WITHIN: Duration = Duration::from_secs(15);

/// How long a process asked to quit has to before it can be ended by force.
const QUITS_WITHIN: Duration = Duration::from_secs(5);

pub use bento_privacy::Kind;

fn name_of(kind: Kind) -> &'static str {
    match kind {
        Kind::Screen => "screen",
        Kind::Microphone => "microphone",
        Kind::Camera => "camera",
    }
}

/// Which screen, microphone or camera.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Monitor {
        name: String,
        model: Option<String>,
    },
    Window {
        title: Option<String>,
        app: Option<String>,
    },
    /// A microphone or a camera, by its name.
    Device(String),
}

impl Target {
    /// What tells it from another of its kind. A window's title changes while it's the same.
    fn key(&self) -> String {
        match self {
            Self::Monitor { name, .. } => format!("monitor:{name}"),
            Self::Window { app, .. } => format!("window:{}", app.as_deref().unwrap_or_default()),
            Self::Device(name) => format!("device:{name}"),
        }
    }

    /// What the history calls it. A window goes by its app: its title, like a page's or a
    /// document's, isn't to be kept.
    fn in_history(&self) -> String {
        match self {
            Self::Monitor {
                name,
                model: Some(model),
            } => format!("{name} ({model})"),
            Self::Monitor { name, .. } | Self::Device(name) => name.clone(),
            Self::Window { app: Some(app), .. } => format!("{app} window"),
            Self::Window { .. } => String::from("Window"),
        }
    }

    fn to_value(&self) -> Value {
        match self {
            Self::Monitor { name, model } => {
                json!({ "type": "monitor", "name": name, "detail": model })
            }
            Self::Window { title, app } => {
                json!({ "type": "window", "name": title, "detail": app })
            }
            Self::Device(name) => json!({ "type": "device", "name": name, "detail": null }),
        }
    }
}

/// How a use is stopped.
#[derive(Debug, Clone, PartialEq)]
enum Stop {
    /// The screencast sessions, which bento stops.
    Casts(Vec<u64>),
    /// The recordings, by their index in the sound server, which are muted.
    Mute(Vec<u32>),
    /// The app's streams, by their nodes, which PipeWire takes away.
    Streams(Vec<u32>),
    /// The process ends.
    End(Process),
    /// There's no way to: what's behind it isn't known.
    None,
}

impl Stop {
    /// The same use found twice, as an app that records twice, stops as one. Ending it stops all
    /// of it, so that's what's left when one of them can't be stopped another way.
    fn and(self, other: Self) -> Self {
        fn joined<T: PartialEq>(mut one: Vec<T>, other: Vec<T>) -> Vec<T> {
            for item in other {
                if !one.contains(&item) {
                    one.push(item);
                }
            }
            one
        }
        match (self, other) {
            (Self::Casts(one), Self::Casts(other)) => Self::Casts(joined(one, other)),
            (Self::Mute(one), Self::Mute(other)) => Self::Mute(joined(one, other)),
            (Self::Streams(one), Self::Streams(other)) => Self::Streams(joined(one, other)),
            (Self::End(process), _) | (_, Self::End(process)) => Self::End(process),
            (one, Self::None) => one,
            (_, other) => other,
        }
    }

    fn name(&self) -> Option<&'static str> {
        match self {
            Self::Casts(_) | Self::Streams(_) => Some("stop"),
            Self::Mute(_) => Some("mute"),
            Self::End(_) => Some("end"),
            Self::None => None,
        }
    }
}

/// A use as it's found.
#[derive(Debug, Clone, PartialEq)]
struct Found {
    kind: Kind,
    app: App,
    target: Target,
    stop: Stop,
    /// Whether the app itself is muted.
    muted: bool,
    /// Whether the microphone it records is.
    device_muted: bool,
}

/// A use, from when it's first found until it isn't anymore.
#[derive(Debug, Clone, PartialEq)]
pub struct Use {
    /// What tells it from the others there are, which the commands take.
    pub id: String,
    pub kind: Kind,
    pub app: App,
    pub target: Target,
    /// In seconds since 1970, as are the others.
    pub since: u64,
    muted: bool,
    muted_since: Option<u64>,
    device_muted: bool,
    stop: Stop,
    /// Whether its process was asked to quit, and still runs after a while.
    refused: bool,
}

impl Use {
    fn in_history(&self) -> Now {
        Now {
            key: self.id.clone(),
            kind: self.kind,
            app_id: self.app.id.clone(),
            app: self.app.name.clone(),
            target: self.target.in_history(),
            since: self.since,
        }
    }

    fn to_value(&self) -> Value {
        json!({
            "id": self.id,
            "kind": name_of(self.kind),
            "app": {
                "id": self.app.id,
                "name": self.app.name,
                "icon": self.app.icon,
                "pid": self.app.process.map(|process| process.pid),
            },
            "target": self.target.to_value(),
            "since": self.since,
            "muted": self.muted,
            "mutedSince": self.muted_since,
            "deviceMuted": self.device_muted,
            "stop": self.stop.name(),
            "refused": self.refused,
        })
    }
}

/// The uses there are after `found`, from those there were: one that goes on keeps when it began,
/// which `began` says for one from before this program started.
fn update(
    before: &[Use],
    found: Vec<Found>,
    now: u64,
    began: impl Fn(&str) -> Option<u64>,
    refused: impl Fn(Process) -> bool,
) -> Vec<Use> {
    let mut uses: Vec<Use> = Vec::new();
    for one in found {
        let app = match (&one.app.id, one.app.process) {
            (Some(id), _) => id.clone(),
            (None, Some(process)) => format!("{}:{}", one.app.name, process.pid),
            (None, None) => one.app.name.clone(),
        };
        let id = format!("{}/{app}/{}", name_of(one.kind), one.target.key());
        if let Some(same) = uses.iter_mut().find(|other| other.id == id) {
            same.stop = same.stop.clone().and(one.stop);
            // It's heard while any of its recordings is.
            same.muted &= one.muted;
            same.device_muted &= one.device_muted;
            continue;
        }
        let refused = matches!(one.stop, Stop::End(process) if refused(process));
        uses.push(Use {
            id,
            kind: one.kind,
            app: one.app,
            target: one.target,
            since: now,
            muted: one.muted,
            muted_since: None,
            device_muted: one.device_muted,
            stop: one.stop,
            refused,
        });
    }
    for one in &mut uses {
        let was = before.iter().find(|was| was.id == one.id);
        one.since = was
            .map(|was| was.since)
            .or_else(|| began(&one.id))
            .unwrap_or(now);
        one.muted_since = one
            .muted
            .then(|| was.and_then(|was| was.muted_since).unwrap_or(now));
    }
    // In the order they began, whatever order they're found in.
    uses.sort_by(|a, b| (a.since, &a.id).cmp(&(b.since, &b.id)));
    uses
}

/// A screencast, as bento says it.
#[derive(Debug, Clone, PartialEq)]
struct Cast {
    session: u64,
    target: Target,
    stoppable: bool,
    /// The process that takes it, for one that isn't PipeWire's.
    pid: Option<i32>,
    /// Its PipeWire node.
    node: Option<u32>,
}

impl Cast {
    /// Reads one that's streaming, and shows something.
    fn from_value(value: &Value) -> Option<Self> {
        if value["active"] != true {
            return None;
        }
        let text = |value: &Value| value.as_str().map(str::to_owned);
        let target = &value["target"];
        let target = match target["type"].as_str()? {
            "monitor" => Target::Monitor {
                name: text(&target["name"])?,
                model: text(&target["model"]).filter(|model| model != "Unknown"),
            },
            "window" => Target::Window {
                title: text(&target["title"]).filter(|title| !title.is_empty()),
                app: text(&target["appId"]).map(|id| App::of_id(&id).map_or(id, |app| app.name)),
            },
            _ => return None,
        };
        Some(Self {
            session: value["session"].as_u64()?,
            target,
            stoppable: value["stoppable"] == true,
            pid: value["pid"].as_i64().and_then(|pid| pid.try_into().ok()),
            node: value["node"].as_u64().and_then(|node| node.try_into().ok()),
        })
    }
}

/// An app that nothing is known of.
fn unknown() -> App {
    App {
        name: String::from("Unknown App"),
        ..App::default()
    }
}

/// The process of `client`, with the program each runs from `program`: the one the kernel says, but
/// for PipeWire's own, which its PulseAudio server connects apps from; or else the one it says it
/// is, if that runs the program it says it does.
fn process_of(client: &Client, program: impl Fn(i32) -> Option<String>) -> Option<i32> {
    let own = client.pid.filter(|pid| {
        let program = program(*pid);
        program.is_some_and(|program| !PIPEWIRE.contains(&program.as_str()))
    });
    own.or_else(|| {
        let (pid, binary) = client.said_pid.zip(client.binary.as_deref())?;
        (program(pid).as_deref() == Some(binary)).then_some(pid)
    })
}

/// The app connected to PipeWire as `client`.
fn app_of_client(client: &Client) -> App {
    // The portal says a sandboxed app's id, and the kernel the process of one that isn't.
    let sandboxed = client.app_id.as_deref().filter(|id| !id.is_empty());
    if let Some(app) = sandboxed.and_then(App::of_id) {
        return app;
    }
    if let Some(app) = process_of(client, program_name).and_then(App::of_process) {
        return app;
    }
    let program = client.binary.as_deref().and_then(App::of_program);
    program.unwrap_or_else(|| App {
        name: sandboxed
            .map(str::to_owned)
            .or_else(|| client.name.clone())
            .unwrap_or_else(|| unknown().name),
        ..App::default()
    })
}

/// What an app uses something by, for as long as it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Source {
    /// A recording, by its index in the sound server.
    Recording(u32),
    /// A PipeWire node that takes a screencast or a camera.
    Node(u32),
}

/// The apps behind the sources there are. One that's found stays its source's: as an app quits, its
/// process goes a moment before what it used does, which would be somebody else's then.
#[derive(Default)]
struct Apps {
    known: HashMap<Source, App>,
    /// Those asked about in this look.
    seen: HashSet<Source>,
}

impl Apps {
    fn of(&mut self, source: Source, find: impl FnOnce() -> App) -> App {
        self.seen.insert(source);
        if let Some(app) = self.known.get(&source) {
            return app.clone();
        }
        let app = find();
        if app.id.is_some() || app.process.is_some() {
            self.known.insert(source, app.clone());
        }
        app
    }

    /// Ends a look: what it didn't ask about is gone, and its number may be another's next.
    fn looked(&mut self) {
        let seen = std::mem::take(&mut self.seen);
        self.known.retain(|source, _| seen.contains(source));
    }
}

pub struct PrivacyService {
    devices: Rc<DeviceService>,
    graph: RefCell<Option<Rc<GraphWatch>>>,
    cameras: RefCell<Option<Rc<CameraWatch>>>,
    casts: RefCell<Vec<Cast>>,
    /// The screencasts nobody takes yet, by their nodes, and since when.
    untaken: RefCell<HashMap<u32, Instant>>,
    apps: RefCell<Apps>,
    /// The processes asked to quit, and when.
    asked: RefCell<HashMap<Process, Instant>>,
    uses: RefCell<Vec<Use>>,
    history: RefCell<Option<History>>,
    /// Whether a look is on its way.
    looking: Cell<bool>,
    say: Box<dyn Fn(&Value)>,
}

impl PrivacyService {
    /// Watches what's in use, saying it as `privacy`, and `stop-cast` for bento to stop a
    /// screencast.
    pub fn start(devices: Rc<DeviceService>, say: impl Fn(&Value) + 'static) -> Rc<Self> {
        let this = Rc::new(Self {
            devices,
            graph: RefCell::default(),
            cameras: RefCell::default(),
            casts: RefCell::default(),
            untaken: RefCell::default(),
            apps: RefCell::default(),
            asked: RefCell::default(),
            uses: RefCell::default(),
            history: RefCell::new(bento_privacy::path().map(|path| History::new(path, now()))),
            looking: Cell::new(false),
            say: Box::new(say),
        });
        let look = |weak: Weak<Self>| {
            move || {
                if let Some(this) = weak.upgrade() {
                    this.look_soon(Duration::ZERO);
                }
            }
        };
        this.devices.listen(look(Rc::downgrade(&this)));
        *this.graph.borrow_mut() = Some(GraphWatch::start(look(Rc::downgrade(&this))));
        *this.cameras.borrow_mut() = Some(CameraWatch::start(look(Rc::downgrade(&this))));
        this.publish();
        let weak = Rc::downgrade(&this);
        glib::timeout_add_local_once(GOES_ON_WITHIN, move || {
            if let Some(this) = weak.upgrade() {
                this.with_history(|history| history.settle());
            }
        });
        let weak = Rc::downgrade(&this);
        glib::timeout_add_seconds_local(BEAT as u32, move || {
            let Some(this) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            this.with_history(|history| history.beat(now()));
            glib::ControlFlow::Continue
        });
        this
    }

    /// Keeps the history of what was in use for `days` from now on, or none with nothing.
    pub fn keep_history(&self, days: Option<u32>) {
        self.with_history(|history| history.keep(days, now()));
        self.write_history();
    }

    fn with_history(&self, f: impl FnOnce(&mut History)) {
        if let Some(history) = &mut *self.history.borrow_mut() {
            f(history);
        }
    }

    fn write_history(&self) {
        let uses: Vec<Now> = self.uses.borrow().iter().map(Use::in_history).collect();
        self.with_history(|history| history.update(&uses, now()));
    }

    /// The screencasts there are, as bento says them.
    pub fn set_casts(self: &Rc<Self>, casts: &Value) {
        let casts = casts.as_array().into_iter().flatten();
        *self.casts.borrow_mut() = casts.filter_map(Cast::from_value).collect();
        self.look_soon(Duration::ZERO);
    }

    /// Stops the use `id`. With `force`, a process that didn't quit ends at once.
    pub fn stop(self: &Rc<Self>, id: &str, force: bool) {
        let Some(stop) = self.stop_of(id) else { return };
        match stop {
            Stop::Casts(sessions) => {
                for session in sessions {
                    (self.say)(&json!({ "type": "stop-cast", "session": session }));
                }
            }
            Stop::Mute(streams) => self.mute(&streams, true),
            Stop::Streams(nodes) => {
                if let Some(graph) = &*self.graph.borrow() {
                    nodes.into_iter().for_each(|node| graph.destroy(node));
                }
            }
            Stop::End(process) => {
                process.end(force);
                let mut asked = self.asked.borrow_mut();
                asked.retain(|process, _| process.runs());
                asked.entry(process).or_insert_with(Instant::now);
                drop(asked);
                let weak = Rc::downgrade(self);
                glib::timeout_add_local_once(QUITS_WITHIN, move || {
                    if let Some(this) = weak.upgrade() {
                        this.look_soon(Duration::ZERO);
                    }
                });
            }
            Stop::None => (),
        }
    }

    /// Lets the recording `id` be heard again.
    pub fn unmute(&self, id: &str) {
        if let Some(Stop::Mute(streams)) = self.stop_of(id) {
            self.mute(&streams, false);
        }
    }

    fn stop_of(&self, id: &str) -> Option<Stop> {
        let uses = self.uses.borrow();
        uses.iter()
            .find(|one| one.id == id)
            .map(|one| one.stop.clone())
    }

    fn mute(&self, streams: &[u32], muted: bool) {
        for stream in streams {
            self.devices
                .set_stream_muted(DeviceKind::Input, *stream, muted);
        }
    }

    /// Looks what's in use once what's being done now is, so that several changes are one look.
    fn look_soon(self: &Rc<Self>, after: Duration) {
        if after.is_zero() && self.looking.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(after, move || {
            if let Some(this) = weak.upgrade() {
                this.looking.set(false);
                this.look();
            }
        });
    }

    fn look(self: &Rc<Self>) {
        let mut found = self.screens();
        found.extend(self.microphones());
        found.extend(self.cameras());
        self.apps.borrow_mut().looked();
        let asked = self.asked.borrow().clone();
        let refused = |process: Process| {
            let at = asked.get(&process);
            at.is_some_and(|at| at.elapsed() >= QUITS_WITHIN)
        };
        let history = self.history.borrow();
        let began = |id: &str| history.as_ref()?.began(id);
        let uses = update(&self.uses.borrow(), found, now(), began, refused);
        drop(history);
        if *self.uses.borrow() != uses {
            *self.uses.borrow_mut() = uses;
            self.publish();
            self.write_history();
        }
    }

    fn publish(&self) {
        let uses = self.uses.borrow();
        let uses: Vec<Value> = uses.iter().map(Use::to_value).collect();
        (self.say)(&json!({ "type": "privacy", "uses": uses }));
    }

    fn screens(self: &Rc<Self>) -> Vec<Found> {
        let casts = self.casts.borrow();
        let graph = self.graph.borrow();
        let mut untaken = self.untaken.borrow_mut();
        untaken.retain(|node, _| casts.iter().any(|cast| cast.node == Some(*node)));
        let mut found = Vec::new();
        for cast in casts.iter() {
            let mut apps: Vec<App> = Vec::new();
            if let Some(pid) = cast.pid {
                // wlr-screencopy's last on for a while after the process that took them.
                let Some(app) = App::of_process(pid) else {
                    continue;
                };
                apps.push(app);
            } else if let Some(node) = cast.node {
                if let Some(graph) = &*graph {
                    for (taker, client) in graph.graph().takers(node) {
                        let source = Source::Node(taker);
                        let mut known = self.apps.borrow_mut();
                        apps.push(known.of(source, || app_of_client(&client)));
                    }
                }
                if apps.is_empty() {
                    let since = *untaken.entry(node).or_insert_with(Instant::now);
                    let left = UNKNOWN_AFTER.saturating_sub(since.elapsed());
                    if !left.is_zero() {
                        self.look_soon(left);
                        continue;
                    }
                } else {
                    untaken.remove(&node);
                }
            }
            if apps.is_empty() {
                apps.push(unknown());
            }
            for app in apps {
                let stop = if cast.stoppable {
                    Stop::Casts(vec![cast.session])
                } else {
                    app.process.map_or(Stop::None, Stop::End)
                };
                found.push(Found {
                    kind: Kind::Screen,
                    app,
                    target: cast.target.clone(),
                    stop,
                    muted: false,
                    device_muted: false,
                });
            }
        }
        found
    }

    fn microphones(&self) -> Vec<Found> {
        let (inputs, recording) = self.devices.recording();
        let recording = recording.iter().filter(|stream| !stream.paused);
        recording
            .map(|stream| {
                let device = inputs.iter().find(|device| device.name == stream.device);
                let name = device.map_or(&stream.device, |device| {
                    [&device.title, &device.label]
                        .into_iter()
                        .find(|name| !name.is_empty())
                        .unwrap_or(&device.name)
                });
                Found {
                    kind: Kind::Microphone,
                    app: self
                        .apps
                        .borrow_mut()
                        .of(Source::Recording(stream.index), || {
                            self.app_of_stream(stream)
                        }),
                    target: Target::Device(name.clone()),
                    stop: Stop::Mute(vec![stream.index]),
                    muted: stream.muted,
                    device_muted: device.is_some_and(|device| device.muted),
                }
            })
            .collect()
    }

    /// The app of a recording: PipeWire's word for it before what the app says of itself.
    fn app_of_stream(&self, stream: &Stream) -> App {
        let graph = self.graph.borrow();
        let client = graph
            .as_ref()
            .zip(stream.node())
            .map(|(graph, node)| graph.graph().client_of(node))
            .filter(|client| *client != Client::default())
            .unwrap_or_else(|| Client {
                name: Some(stream.app.clone()),
                said_pid: stream.pid,
                binary: stream.binary.clone(),
                ..Client::default()
            });
        let mut app = app_of_client(&client);
        app.icon = app.icon.or_else(|| stream.icon.clone());
        app
    }

    fn cameras(&self) -> Vec<Found> {
        let mut found = Vec::new();
        if let Some(graph) = &*self.graph.borrow() {
            for user in graph.graph().camera_users() {
                found.push(Found {
                    kind: Kind::Camera,
                    app: self
                        .apps
                        .borrow_mut()
                        .of(Source::Node(user.node), || app_of_client(&user.client)),
                    target: Target::Device(user.camera),
                    stop: Stop::Streams(vec![user.node]),
                    muted: false,
                    device_muted: false,
                });
            }
        }
        let holders = self.cameras.borrow().as_ref().map(|c| c.holders());
        for Holder { pid, camera } in holders.unwrap_or_default() {
            let Some(app) = App::of_process(pid) else {
                continue;
            };
            found.push(Found {
                kind: Kind::Camera,
                stop: app.process.map_or(Stop::None, Stop::End),
                app,
                target: Target::Device(camera),
                muted: false,
                device_muted: false,
            });
        }
        found
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn microphone(app: &str, index: u32, muted: bool) -> Found {
        Found {
            kind: Kind::Microphone,
            app: App {
                id: Some(app.into()),
                name: app.into(),
                ..App::default()
            },
            target: Target::Device("Desk Microphone".into()),
            stop: Stop::Mute(vec![index]),
            muted,
            device_muted: false,
        }
    }

    fn uses(before: &[Use], found: Vec<Found>, now: u64) -> Vec<Use> {
        update(before, found, now, |_| None, |_| false)
    }

    #[test]
    fn a_use_keeps_when_it_began_and_when_it_was_muted() {
        let first = uses(&[], vec![microphone("hearth", 1, false)], 100);
        assert_eq!((first[0].since, first[0].muted_since), (100, None));
        let muted = uses(&first, vec![microphone("hearth", 1, true)], 160);
        assert_eq!((muted[0].since, muted[0].muted_since), (100, Some(160)));
        let later = uses(&muted, vec![microphone("hearth", 1, true)], 200);
        assert_eq!(later, muted);
        // Ended, and begun again.
        let gone = uses(&later, Vec::new(), 300);
        assert!(gone.is_empty());
        let again = uses(&gone, vec![microphone("hearth", 2, false)], 400);
        assert_eq!(again[0].since, 400);
        // One that went on while bento restarted, which the history knows of.
        let found = vec![microphone("hearth", 2, false)];
        let on = update(&[], found, 500, |_| Some(100), |_| false);
        assert_eq!(on[0].since, 100);
    }

    #[test]
    fn the_history_doesnt_have_a_windows_title() {
        let window = Target::Window {
            title: Some("Quarterly Plan".into()),
            app: Some("Folio".into()),
        };
        assert_eq!(window.in_history(), "Folio window");
        let monitor = Target::Monitor {
            name: "DP-1".into(),
            model: Some("Aster 27Q".into()),
        };
        assert_eq!(monitor.in_history(), "DP-1 (Aster 27Q)");
    }

    #[test]
    fn an_app_recording_twice_is_one_use_heard_while_either_is() {
        let found = vec![
            microphone("hearth", 1, true),
            microphone("comet", 7, false),
            microphone("hearth", 2, false),
        ];
        let uses = uses(&[], found, 100);
        assert_eq!(uses.len(), 2);
        let hearth = uses.iter().find(|one| one.app.name == "hearth").unwrap();
        assert!(!hearth.muted);
        assert_eq!(hearth.stop, Stop::Mute(vec![1, 2]));
    }

    #[test]
    fn an_app_recording_through_pulseaudio_isnt_pipewire() {
        let program = |pid: i32| match pid {
            9 => Some(String::from("pipewire")),
            400 => Some(String::from("hearth")),
            _ => None,
        };
        let client = |pid: i32, said_pid: i32, binary: &str| Client {
            pid: Some(pid),
            said_pid: Some(said_pid),
            binary: Some(binary.into()),
            ..Client::default()
        };
        assert_eq!(process_of(&client(400, 400, "hearth"), program), Some(400));
        assert_eq!(process_of(&client(9, 400, "hearth"), program), Some(400));
        // In a sandbox, its number is another process's outside.
        assert_eq!(process_of(&client(9, 400, "comet"), program), None);
        assert_eq!(process_of(&client(9, 3, "comet"), program), None);
    }

    #[test]
    fn an_app_stays_a_recordings_until_the_recording_goes() {
        let hearth = microphone("hearth", 1, false).app;
        let mut apps = Apps::default();
        let source = Source::Recording(1);
        assert_eq!(apps.of(source, || hearth.clone()), hearth);
        apps.looked();
        // Its process is gone, and all there is of it is what it called itself.
        assert_eq!(apps.of(source, unknown), hearth);
        apps.looked();
        apps.looked();
        assert_eq!(apps.of(source, unknown), unknown());
    }

    #[test]
    fn what_can_only_end_ends() {
        let process = Process::of(std::process::id() as i32).unwrap();
        let end = Stop::End(process);
        assert_eq!(Stop::Streams(vec![1]).and(end.clone()), end);
        assert_eq!(end.clone().and(Stop::Casts(vec![1])), end);
        assert_eq!(Stop::Casts(vec![1]).and(Stop::None), Stop::Casts(vec![1]));
        assert_eq!(
            Stop::Casts(vec![1]).and(Stop::Casts(vec![1, 2])),
            Stop::Casts(vec![1, 2])
        );
    }

    #[test]
    fn only_a_cast_that_streams_something_uses_the_screen() {
        let cast = |active: bool, target: Value| {
            Cast::from_value(&json!({
                "session": 4, "active": active, "stoppable": true, "node": 50, "target": target,
            }))
        };
        let monitor = json!({ "type": "monitor", "name": "DP-1", "model": "Aster 27Q" });
        let read = cast(true, monitor.clone()).unwrap();
        assert_eq!((read.session, read.node, read.pid), (4, Some(50), None));
        assert!(cast(false, monitor).is_none(), "paused");
        assert!(cast(true, Value::Null).is_none(), "shows nothing");
    }
}
