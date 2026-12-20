//! The session host: how the layout engine, which runs once for the whole session, sees and
//! changes what bento owns.
//!
//! The engine sees every monitor, workspace and window as objects. [`Host`] remembers what the
//! engine was told about them, and before each event [`Layout::flush_engine`] sends what changed
//! since, as a `sync`, so that the engine's objects are current when it handles the event. Events
//! come from deep inside workspaces and their tiling spaces, which queue them with [`queue`];
//! the layout sends them at the end of its public methods, and in its refresh. What the engine
//! answers is carried out here: window placements, the order they're stacked in, the nodes it
//! draws, cameras, focus, and changes to the workspace structure, each routed to the workspace
//! or monitor it concerns.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use niri_config::{OutputName, TilingOption, WorkspaceReference};
use niri_ipc::{LayoutEngineActionArg, LayoutEngineActionArgType, LayoutEngineOptionValue};
use serde_json::{json, Value};
use smithay::output::Output;
use smithay::utils::{Logical, Point, Rectangle};

use super::engine;
use super::protocol::{
    CameraChange, Grab, GroupInfo, MonitorInfo, Op, Output as EngineOutput, Rect, SearchInfo,
    SyncInfo, TimerStart, TreeOp, Verdict, Wh, WindowChange, Xy,
};
use crate::layout::monitor::InsertWorkspace;
use crate::layout::workspace::WorkspaceId;
use crate::layout::{
    ActivateWindow, InteractiveMoveState, Layout, LayoutElement, MonitorSet, NodeHit,
};
use crate::utils::transaction::Transaction;
use crate::utils::{output_size, ResizeEdge};

/// Most rounds of sending events and what changed because of them in one flush, in case the layout
/// keeps answering what it's told.
const MAX_ROUNDS: usize = 8;

/// Longest wait, in milliseconds, that bento schedules a timer for, and most timers that can be
/// waiting at once, whatever the layout asks, so that it can't flood bento's event loop.
const MAX_TIMER_DELAY_MS: u64 = 3_600_000;
const MAX_TIMERS: usize = 128;

/// Calls in a row that may run out of time or fail before bento gives up on the engine and runs
/// the fallback one, so that an engine that keeps failing can't stall every frame.
const MAX_FAILURES: u32 = 3;

struct Queued {
    event: Value,
    anim: Option<niri_config::Animation>,
    /// Transaction that the windows that resize because of the event are in together with the
    /// window that caused it.
    transaction: Option<Transaction>,
}

thread_local! {
    static QUEUE: RefCell<Vec<Queued>> = const { RefCell::new(Vec::new()) };
    /// How many things that the layout did are being carried out, which it isn't told about.
    static SILENCED: Cell<u32> = const { Cell::new(0) };
}

/// Queues an event for the layout, which gets it when the layout is flushed.
pub fn queue(event: Value) {
    queue_with(event, None);
}

/// Queues an event, with the animation that windows move with because of it, instead of the
/// configured one.
pub fn queue_with(event: Value, anim: Option<niri_config::Animation>) {
    if SILENCED.get() == 0 {
        QUEUE.with_borrow_mut(|queue| {
            queue.push(Queued {
                event,
                anim,
                transaction: None,
            })
        });
    }
}

/// Queues an event, with the transaction that the windows resizing because of it share with the
/// window that caused it, like one that closes.
pub fn queue_with_transaction(event: Value, transaction: Option<Transaction>) {
    if SILENCED.get() == 0 {
        QUEUE.with_borrow_mut(|queue| {
            queue.push(Queued {
                event,
                anim: None,
                transaction,
            })
        });
    }
}

/// Queues an event even while what the layout asked for is carried out, for events that aren't
/// about what the layout did, like the keyboard going back to the apps.
fn queue_unsilenced(event: Value) {
    QUEUE.with_borrow_mut(|queue| {
        queue.push(Queued {
            event,
            anim: None,
            transaction: None,
        })
    });
}

/// Runs something that carries out what the layout asked for, which the layout isn't told
/// about: events it causes aren't queued.
fn silenced<R>(f: impl FnOnce() -> R) -> R {
    SILENCED.set(SILENCED.get() + 1);
    let res = f();
    SILENCED.set(SILENCED.get() - 1);
    res
}

fn take_queue() -> Vec<Queued> {
    QUEUE.with_borrow_mut(std::mem::take)
}

/// Longest a step of handling an event may take before it's logged as slow: about a frame.
const SLOW: Duration = Duration::from_millis(16);

/// Logs a step of handling an event of type `kind` that took longer than a frame.
fn note_slow(step: &str, kind: &str, took: Duration) {
    if took > SLOW {
        warn!(
            "{step} for {kind:?} took {:.1} ms",
            took.as_secs_f64() * 1000.
        );
    }
}

/// Sends a call to the layout engine and reads its answer.
fn call(call: &Value) -> anyhow::Result<EngineOutput> {
    let out = engine::call(&call.to_string())?;
    serde_json::from_str(&out).context("error reading the layout's answer")
}

/// Asks the layout something, as it is now. It's not told what changed since it was last told, and
/// it changes nothing.
pub fn query(event: Value) -> Option<Value> {
    match call(&json!({ "event": event })) {
        Ok(out) => {
            for log in &out.logs {
                info!("layout engine: {log}");
            }
            if let Some(error) = &out.error {
                warn!("error in the layout engine: {error}");
                return None;
            }
            Some(out.result)
        }
        Err(err) => {
            warn!("error in the tiling layout: {err:?}");
            None
        }
    }
}

/// A move or resize with the pointer that the layout asked for while handling a press on one of
/// its nodes, for the input code that delivered the press to start.
#[derive(Debug, Clone, PartialEq)]
pub enum NodeGrab<Id> {
    Move(Id),
    Resize { window: Id, edges: ResizeEdge },
}

/// A drag of one of the layout's windows, as the layout last heard.
#[derive(Debug)]
struct Drag {
    last: Value,
    /// The move to tell the layout about with the next frame, see [`Layout::send_drag_move`].
    pending: Option<Value>,
}

/// What bento's event loop is to do about the layout's timers, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerRequest {
    /// Call [`Layout::fire_engine_timer`] with the same `instance` and `id` after `delay`.
    Start {
        instance: u64,
        id: u64,
        delay: Duration,
    },
    /// Forget a timer that was started.
    Cancel { instance: u64, id: u64 },
    /// Forget every timer that was started: the instance they belong to is gone.
    CancelAll,
}

/// Who has the keyboard focus, which decides whether the layout can take the keyboard.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum KeyboardOwner {
    /// The layout's windows, or nothing on its workspaces.
    #[default]
    Layout,
    LockScreen,
    /// Anything else, like a layer surface or the overview.
    Other,
}

/// Why the keyboard went back to the apps, when it wasn't the layout that gave it back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyboardRelease {
    Escape,
    Click,
    Lock,
    Focus,
}

impl KeyboardRelease {
    fn reason(self) -> &'static str {
        match self {
            KeyboardRelease::Escape => "escape",
            KeyboardRelease::Click => "click",
            KeyboardRelease::Lock => "lock",
            KeyboardRelease::Focus => "focus",
        }
    }
}

/// A key that the layout gets while it holds the keyboard.
#[derive(Debug, Clone, PartialEq)]
pub struct EngineKey {
    /// The key's xkb name with the modifiers applied, like `A` or `Return`.
    pub name: String,
    /// What the key types, or nothing.
    pub text: String,
    /// Shift, Ctrl, Alt and Super.
    pub modifiers: [bool; 4],
    pub pressed: bool,
    pub repeat: bool,
    /// The layout's action that the key's bind would run if the layout didn't hold the keyboard,
    /// with its arguments as the bind writes them.
    pub action: Option<(String, Vec<TilingOption>)>,
}

fn modifiers_json([shift, ctrl, alt, logo]: [bool; 4]) -> Value {
    json!({ "shift": shift, "ctrl": ctrl, "alt": alt, "super": logo })
}

/// Windows get focus when the pointer comes onto them, as the running layout asks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FocusFollowsMouse {
    /// Only windows that focusing scrolls the view to by at most this many working area widths.
    pub max_scroll: Option<f64>,
}

/// What the layout engine was told about the session, and what it asked bento to do that needs
/// remembering.
#[derive(Debug, Default)]
pub struct Host {
    /// Engine generation that the instance was created in, or 0 if it doesn't exist.
    generation: u64,
    /// Generation in which creating the instance failed, to not retry over and over.
    failed_generation: u64,
    /// Calls in a row that ran out of time or failed, to give up on an engine that keeps
    /// failing.
    failures: u32,
    /// What the layout was last told about each monitor, workspace and window.
    monitors: HashMap<String, Value>,
    workspaces: HashMap<u64, Value>,
    windows: HashMap<u64, Value>,
    /// Every group, as the layout was last told. It hears about all of them at once, since there
    /// are few.
    groups: Option<Vec<GroupInfo>>,
    /// The search, as the layout was last told: it only hears about what changed.
    search: Option<SearchInfo>,
    focused_monitor: Option<String>,
    settings: Option<Value>,
    /// What to tell the layout about again, because it changed it and bento may not agree.
    resend_all: bool,
    resend_workspaces: HashSet<u64>,
    resend_windows: HashSet<u64>,
    /// Whether the layout's exposed state changed since it was last asked for.
    state_changed: bool,
    drag: Option<Drag>,
    /// Something an app drags, like a file, as the layout last heard.
    dnd: Option<Drag>,
    /// What the layout asked to start with the pointer, until the input code takes it.
    grab: Option<Grab>,
    /// Windows the layout asked to close, until bento takes them, see [`Layout::take_closes`].
    closes: Vec<u64>,
    /// Whether events are being sent, which carrying out what the layout answers doesn't start
    /// again.
    flushing: bool,
    /// Increases with every new instance of the layout, so that what belongs to an older one, like
    /// a timer that comes due, can tell.
    instance: u64,
    /// Ids of the timers that this instance has waiting.
    timers: HashSet<u64>,
    /// What the event loop is to do about timers, until it asks.
    timer_requests: Vec<TimerRequest>,
    /// Whether the layout holds the keyboard.
    keyboard_grabbed: bool,
    /// Whether windows get focus when the pointer comes onto them, as the layout says.
    focus_follows_mouse: Option<FocusFollowsMouse>,
    keyboard_owner: KeyboardOwner,
    /// Whether the layout was last told that it can take the keyboard.
    keyboard_told: Option<bool>,
    /// The modifiers held (shift, ctrl, alt, super), and as the layout was last told.
    modifiers: [bool; 4],
    modifiers_told: [bool; 4],
    /// What the layout asked a screen reader to say, until the accessibility code takes it.
    announcement: Option<String>,
    /// The layout's settings that it wrote, until bento writes them to its file.
    setting_writes: Vec<(String, serde_json::Value)>,
}

impl Host {
    /// Forgets what the layout was told, for a new instance.
    fn reset(&mut self) {
        self.monitors.clear();
        self.workspaces.clear();
        self.windows.clear();
        self.groups = None;
        self.search = None;
        self.focused_monitor = None;
        self.settings = None;
        self.resend_all = false;
        self.resend_workspaces.clear();
        self.resend_windows.clear();
        self.drag = None;
        // A new instance doesn't hear about what was being dragged when it started.
        self.dnd = None;
        self.grab = None;
        self.closes.clear();
        self.instance += 1;
        // The layout that held the keyboard and waited for timers is gone, and isn't told.
        self.keyboard_grabbed = false;
        // What it said about focus goes with it.
        self.focus_follows_mouse = None;
        self.keyboard_told = None;
        if !self.timers.is_empty() {
            self.timers.clear();
            self.timer_requests.push(TimerRequest::CancelAll);
        }
    }
}

/// What the session looks like to the layout right now.
struct Snapshot {
    monitors: Vec<Value>,
    workspaces: Vec<Value>,
    windows: Vec<Value>,
    focused_monitor: Option<String>,
}

fn to_value<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// The monitors next to the one at `idx`, as names: left, right, up and down.
fn neighbours(
    rects: &[Rectangle<f64, Logical>],
    names: &[String],
    idx: usize,
) -> [Option<String>; 4] {
    let me = rects[idx];
    let others = || rects.iter().enumerate().filter(|(other, _)| *other != idx);
    let overlap_y = |r: &Rectangle<f64, Logical>| {
        r.loc.y < me.loc.y + me.size.h && me.loc.y < r.loc.y + r.size.h
    };
    let overlap_x = |r: &Rectangle<f64, Logical>| {
        r.loc.x < me.loc.x + me.size.w && me.loc.x < r.loc.x + r.size.w
    };
    let nearest = |candidates: Vec<(usize, f64)>| {
        candidates
            .into_iter()
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(other, _)| names[other].clone())
    };

    let left = others()
        .filter(|(_, r)| overlap_y(r) && r.loc.x + r.size.w <= me.loc.x)
        .map(|(other, r)| (other, me.loc.x - (r.loc.x + r.size.w)))
        .collect();
    let right = others()
        .filter(|(_, r)| overlap_y(r) && me.loc.x + me.size.w <= r.loc.x)
        .map(|(other, r)| (other, r.loc.x - (me.loc.x + me.size.w)))
        .collect();
    let up = others()
        .filter(|(_, r)| overlap_x(r) && r.loc.y + r.size.h <= me.loc.y)
        .map(|(other, r)| (other, me.loc.y - (r.loc.y + r.size.h)))
        .collect();
    let down = others()
        .filter(|(_, r)| overlap_x(r) && me.loc.y + me.size.h <= r.loc.y)
        .map(|(other, r)| (other, r.loc.y - (me.loc.y + me.size.h)))
        .collect();
    [nearest(left), nearest(right), nearest(up), nearest(down)]
}

/// A size change from an action, as the layout gets it.
fn size_change_json(change: niri_ipc::SizeChange) -> Value {
    use niri_ipc::SizeChange;

    let (op, value, unit) = match change {
        SizeChange::SetFixed(value) => ("set", f64::from(value), "px"),
        SizeChange::SetProportion(value) => ("set", value, "%"),
        SizeChange::AdjustFixed(value) => ("adjust", f64::from(value), "px"),
        SizeChange::AdjustProportion(value) => ("adjust", value, "%"),
    };
    json!({ "op": op, "value": value, "unit": unit })
}

fn option_json(arg: &TilingOption) -> Value {
    match arg {
        TilingOption::Bool(value) => json!(value),
        TilingOption::Number(value) => json!(value),
        TilingOption::String(value) => json!(value),
        TilingOption::Gradient(value) => json!(value),
        TilingOption::Pin(value) => json!(value),
        TilingOption::Group(value) => json!(value),
        // Only the shell's file has records.
        TilingOption::Record(_) => Value::Null,
    }
}

impl<W: LayoutElement> Layout<W> {
    /// What the session looks like to the layout right now.
    fn snapshot(&self, with_rects: bool) -> Snapshot {
        let layout_name = engine::name();
        let mut snapshot = Snapshot {
            monitors: Vec::new(),
            workspaces: Vec::new(),
            windows: Vec::new(),
            focused_monitor: None,
        };

        let mut add_windows = |ws: &crate::layout::workspace::Workspace<W>| {
            for info in ws.scrolling().window_infos(&layout_name) {
                let info = if with_rects {
                    info
                } else {
                    super::protocol::WindowInfo { rect: None, ..info }
                };
                snapshot.windows.push(to_value(&info));
            }
        };

        match &self.monitor_set {
            MonitorSet::Normal {
                monitors,
                active_monitor_idx,
                ..
            } => {
                let names: Vec<String> = monitors
                    .iter()
                    .map(|mon| mon.output_name().clone())
                    .collect();
                let rects: Vec<Rectangle<f64, Logical>> = monitors
                    .iter()
                    .map(|mon| {
                        let loc = mon.output().current_location().to_f64();
                        Rectangle::new(loc, output_size(mon.output()))
                    })
                    .collect();

                let mut workspaces = Vec::new();
                let mut monitor_infos = Vec::new();
                for (idx, mon) in monitors.iter().enumerate() {
                    let [left, right, up, down] = neighbours(&rects, &names, idx);
                    monitor_infos.push(to_value(&MonitorInfo {
                        name: names[idx].clone(),
                        size: Wh::from_size(mon.view_size()),
                        scale: mon.scale().fractional_scale(),
                        working_area: Rect::from_rect(mon.working_area()),
                        active: mon.workspaces[mon.active_workspace_idx].id().get(),
                        left,
                        right,
                        up,
                        down,
                    }));
                    let output_name = mon.output().user_data().get::<OutputName>();
                    for (ws_idx, ws) in mon.workspaces.iter().enumerate() {
                        let settings = engine::workspace_settings_json(
                            &self.options.tiling,
                            output_name,
                            ws.name().map(String::as_str),
                        );
                        let info = ws.scrolling().workspace_info(
                            ws.name(),
                            Some(names[idx].clone()),
                            ws_idx,
                            settings,
                        );
                        workspaces.push(to_value(&info));
                        add_windows(ws);
                    }
                }
                snapshot.monitors = monitor_infos;
                snapshot.workspaces = workspaces;
                snapshot.focused_monitor = Some(names[*active_monitor_idx].clone());
            }
            MonitorSet::NoOutputs { workspaces } => {
                for (idx, ws) in workspaces.iter().enumerate() {
                    let settings = engine::workspace_settings_json(
                        &self.options.tiling,
                        None,
                        ws.name().map(String::as_str),
                    );
                    let info = ws
                        .scrolling()
                        .workspace_info(ws.name(), None, idx, settings);
                    snapshot.workspaces.push(to_value(&info));
                    add_windows(ws);
                }
            }
        }
        snapshot
    }

    /// Every group, as the layout is told.
    fn group_infos(&self) -> Vec<GroupInfo> {
        self.groups
            .iter()
            .map(|group| GroupInfo {
                id: group.id,
                windows: group.windows.clone(),
                active: group.active,
            })
            .collect()
    }

    /// What the layout is told about the running search.
    fn search_info(&self) -> Option<SearchInfo> {
        let search = self.search.as_ref()?;
        Some(SearchInfo {
            query: search.field().text().to_owned(),
            hits: search
                .hits()
                .iter()
                .map(|hit| (hit.window, hit.rank as u8))
                .collect(),
        })
    }

    /// Ends the running search, telling the layout, which answers with the window it picked when
    /// asked to. The layout hears the latest matches before the search ends, since Enter picks
    /// from them.
    pub(in crate::layout) fn end_search(&mut self, pick: bool) -> Option<W::Id> {
        let id = self.search.as_ref()?.id();
        let result = self.engine_event(json!({ "type": "searchend", "pick": pick }));
        // The layout may have started another search as this one ended, which stays.
        if self.search.as_ref().is_some_and(|search| search.id() == id) {
            self.search = None;
        }
        let picked = result?["picked"].as_u64()?;
        self.window_by_engine_id(picked)
    }

    /// What changed since the layout was last told, for the events that are about to go to it.
    fn build_sync(&mut self, queued: &[Queued]) -> SyncInfo {
        let snapshot = self.snapshot(false);
        let groups = self.group_infos();
        let search = self.search_info();
        let keyboard_available = self.keyboard_available();
        let host = &mut self.host;
        let mut sync = SyncInfo::default();
        let resend_all = std::mem::take(&mut host.resend_all);

        let mut seen = HashSet::new();
        for info in snapshot.monitors {
            let name = info["name"].as_str().unwrap_or_default().to_owned();
            if resend_all || host.monitors.get(&name) != Some(&info) {
                sync.monitors.push(info.clone());
            }
            seen.insert(name.clone());
            host.monitors.insert(name, info);
        }
        host.monitors.retain(|name, _| {
            let keep = seen.contains(name);
            if !keep {
                sync.removed_monitors.push(name.clone());
            }
            keep
        });

        let mut seen = HashSet::new();
        for info in snapshot.workspaces {
            let id = info["id"].as_u64().unwrap_or_default();
            if resend_all
                || host.resend_workspaces.contains(&id)
                || host.workspaces.get(&id) != Some(&info)
            {
                sync.workspaces.push(info.clone());
            }
            seen.insert(id);
            host.workspaces.insert(id, info);
        }
        host.workspaces.retain(|id, _| {
            let keep = seen.contains(id);
            if !keep {
                sync.removed_workspaces.push(*id);
            }
            keep
        });
        host.resend_workspaces.clear();

        // Windows that the layout doesn't know are added by events, and windows that are gone
        // were removed by them. The layout knows a window added by a queued event once it
        // handles the event, and gets what changed about it after that.
        // A window that a queued `windowmove` moves keeps its workspace in the sync, so that the
        // event is what moves it; the layout takes a window moving in a sync as bento refusing a
        // move that the layout made.
        let moving: HashSet<u64> = queued
            .iter()
            .filter(|queued| queued.event["type"] == "windowmove")
            .filter_map(|queued| queued.event["id"].as_u64())
            .collect();
        let mut seen = HashSet::new();
        for info in snapshot.windows {
            let id = info["id"].as_u64().unwrap_or_default();
            seen.insert(id);
            let Some(told) = host.windows.get(&id) else {
                continue;
            };
            if host.resend_windows.contains(&id) || *told != info {
                let mut sent = info.clone();
                if moving.contains(&id) {
                    sent["workspace"] = told["workspace"].clone();
                }
                sync.windows.push(sent);
                host.windows.insert(id, info);
            }
        }
        let pending: HashSet<u64> = queued
            .iter()
            .filter(|queued| queued.event["type"] == "windowadd")
            .filter_map(|queued| queued.event["window"]["id"].as_u64())
            .collect();
        host.windows
            .retain(|id, _| seen.contains(id) || pending.contains(id));
        host.resend_windows.clear();

        // A window that an event adds is known to the layout from then on, as the event says.
        for queued in queued {
            if queued.event["type"] == "windowadd" {
                if let Some(id) = queued.event["window"]["id"].as_u64() {
                    host.windows.insert(id, queued.event["window"].clone());
                }
            }
        }

        // What the layout does to groups is carried out by bento, which may not agree, so after
        // that it hears about them again.
        if resend_all || host.groups.as_ref() != Some(&groups) {
            host.groups = Some(groups.clone());
            sync.groups = Some(groups);
        }

        if host.search != search {
            sync.search = search.clone();
            host.search = search;
        }

        sync.focus_changed = host.focused_monitor != snapshot.focused_monitor;
        host.focused_monitor = snapshot.focused_monitor.clone();
        sync.focused_monitor = snapshot.focused_monitor;

        let settings = engine::settings_json(&self.options.tiling);
        if host.settings.as_ref() != Some(&settings) {
            host.settings = Some(settings.clone());
            sync.settings = Some(settings);
        }

        if host.keyboard_told != Some(keyboard_available) {
            host.keyboard_told = Some(keyboard_available);
            sync.keyboard_available = Some(keyboard_available);
        }

        sync
    }

    /// Makes sure that the engine has an instance for this session, creating it if the engine was
    /// loaded or reloaded. Returns whether there's one.
    fn ensure_engine(&mut self) -> bool {
        let mut generation = engine::generation();
        if generation == 0 {
            generation = engine::ensure_loaded(&self.options.tiling);
        }
        if self.host.generation == generation {
            return true;
        }
        if self.host.failed_generation == generation {
            return false;
        }

        // The new instance starts from the session as it is, with no search.
        take_queue();
        self.host.reset();
        self.forget_search();
        self.host.generation = generation;

        // What the previous instance turned off around windows comes back on, since what it drew
        // in its place is gone too.
        for ws in self.workspaces_mut() {
            ws.scrolling_mut().reset_decorations();
        }

        let snapshot = self.snapshot(true);
        let windows = snapshot.windows.clone();
        let focused = self.focused_engine_window();

        let mut sync = SyncInfo::default();
        for info in &snapshot.monitors {
            self.host.monitors.insert(
                info["name"].as_str().unwrap_or_default().to_owned(),
                info.clone(),
            );
        }
        for info in &snapshot.workspaces {
            self.host
                .workspaces
                .insert(info["id"].as_u64().unwrap_or_default(), info.clone());
        }
        for info in &windows {
            let mut info = info.clone();
            if let Some(info) = info.as_object_mut() {
                info.remove("rect");
            }
            self.host
                .windows
                .insert(info["id"].as_u64().unwrap_or_default(), info);
        }
        self.host.focused_monitor = snapshot.focused_monitor.clone();
        let settings = engine::settings_json(&self.options.tiling);
        self.host.settings = Some(settings.clone());

        let groups = self.group_infos();
        self.host.groups = Some(groups.clone());

        sync.monitors = snapshot.monitors;
        sync.workspaces = snapshot.workspaces;
        sync.groups = Some(groups);
        sync.focused_monitor = snapshot.focused_monitor;
        let available = self.keyboard_available();
        self.host.keyboard_told = Some(available);
        sync.keyboard_available = Some(available);
        self.host.modifiers_told = self.host.modifiers;

        for ws in self.workspaces_mut() {
            ws.scrolling_mut().reset_tree();
        }

        let event = json!({
            "type": "create",
            "settings": settings,
            "savedState": engine::take_state(),
            "windows": windows,
            "focused": focused,
            "modifiers": modifiers_json(self.host.modifiers),
        });
        if self.send_engine(event, Some(sync), None, None).is_none() {
            self.host.generation = 0;
            // An engine that can't start runs the fallback one instead, unless that's the one
            // that can't.
            if engine::generation() == generation && engine::name() != "fallback" {
                engine::fail(String::from("the layout engine failed to start"));
            } else {
                self.host.failed_generation = generation;
            }
            return false;
        }
        true
    }

    /// Sends what's queued for the layout, and carries out what it answers.
    pub(in crate::layout) fn flush_engine(&mut self) {
        if self.host.flushing {
            return;
        }
        self.host.flushing = true;
        self.flush_rounds();
        self.host.flushing = false;
    }

    fn flush_rounds(&mut self) {
        for _ in 0..MAX_ROUNDS {
            self.prune_groups();
            self.refresh_search();
            if !self.ensure_engine() {
                take_queue();
                break;
            }

            let queued = take_queue();
            let sync = self.build_sync(&queued);
            if queued.is_empty() {
                if sync.is_empty() {
                    break;
                }
                // Tell the layout about what changed, like workspaces that came or went.
                self.send_engine(json!({ "type": "sync" }), Some(sync), None, None);
                continue;
            }

            // Events can name monitors and workspaces that what they tell about removed, like a
            // window moved off a workspace that went away with it, so those go away after.
            let mut sync = sync;
            let removals = sync.take_removals();
            let mut sync = Some(sync);
            for queued in queued {
                self.send_engine(queued.event, sync.take(), queued.anim, queued.transaction);
            }
            if !removals.is_empty() {
                self.send_engine(json!({ "type": "sync" }), Some(removals), None, None);
            }
        }

        // Windows that the layout didn't place go in the middle of the view.
        for ws in self.workspaces_mut() {
            ws.scrolling_mut().place_unplaced();
            ws.scrolling_mut().stack_by_tree();
        }
        self.sync_search_field();
    }

    /// Sends an event to the layout, with what changed before it, and carries out the answer.
    /// Returns the answer's result.
    fn send_engine(
        &mut self,
        event: Value,
        sync: Option<SyncInfo>,
        anim: Option<niri_config::Animation>,
        transaction: Option<Transaction>,
    ) -> Option<Value> {
        let kind = event["type"].as_str().unwrap_or("?").to_owned();
        let call_json = match sync {
            Some(sync) => json!({ "sync": sync, "event": event }),
            None => json!({ "event": event }),
        };
        let started = Instant::now();
        let called = call(&call_json);
        note_slow("layout engine call", &kind, started.elapsed());
        match called {
            Ok(out) => {
                self.host.failures = 0;
                let result = out.result.clone();
                for log in &out.logs {
                    info!("layout engine: {log}");
                }
                if let Some(error) = &out.error {
                    warn!("error in the layout engine: {error}");
                }
                if out.start_failed {
                    let error = out.error.unwrap_or_default();
                    engine::fail(format!("the layout engine failed to start: {error}"));
                    self.host.generation = 0;
                    return None;
                }
                if out.state_changed {
                    self.host.state_changed = true;
                }
                let started = Instant::now();
                silenced(|| self.apply_output(out, anim, transaction));
                note_slow(
                    "applying the layout engine's answer",
                    &kind,
                    started.elapsed(),
                );
                Some(result)
            }
            Err(err) => {
                self.host.failures += 1;
                if self.host.failures >= MAX_FAILURES {
                    self.host.failures = 0;
                    engine::fail(format!(
                        "the layout engine failed {MAX_FAILURES} calls in a row: {err:?}"
                    ));
                } else {
                    warn!("error in the layout engine, starting it over: {err:?}");
                }
                // Create the instance again next time, from where the windows are now.
                self.host.generation = 0;
                None
            }
        }
    }

    /// Sends an event to the layout right away, after what's queued, and returns the answer's
    /// result.
    fn engine_event(&mut self, event: Value) -> Option<Value> {
        self.flush_engine();
        if self.host.generation == 0 {
            return None;
        }
        let sync = self.build_sync(&[]);
        self.host.flushing = true;
        let result = self.send_engine(event, Some(sync), None, None);
        self.host.flushing = false;
        self.flush_engine();
        result
    }

    /// Sends a cancelable event to the layout, and returns how it went.
    fn engine_verdict(&mut self, event: Value) -> Option<Verdict> {
        let result = self.engine_event(event)?;
        serde_json::from_value(result).ok()
    }

    /// Carries out what a layout call changed.
    fn apply_output(
        &mut self,
        out: EngineOutput,
        anim: Option<niri_config::Animation>,
        transaction: Option<Transaction>,
    ) {
        let layout_name = engine::name();

        if !out.ops.is_empty() {
            self.host.resend_all = true;
        }
        for op in out.ops {
            self.apply_op(op);
        }

        // What's drawn goes first: windows move as the transitions of their nodes say, and as
        // the decorations around them leave room.
        let mut stacked = self.apply_tree_ops(out.tree);
        for (id, decorations) in out.decorations {
            if let Some(ws) = self
                .workspace_of_window(id)
                .and_then(|ws| self.workspace_mut(ws))
            {
                ws.scrolling_mut().set_decorations(id, decorations);
            }
        }
        if out.grab.is_some() {
            self.host.grab = out.grab;
        }

        // Group what concerns each workspace.
        let mut changes: HashMap<u64, Vec<WindowChange>> = HashMap::new();
        for change in out.windows {
            if let Some(ws) = self.workspace_of_window(change.id) {
                changes.entry(ws).or_default().push(change);
            }
        }
        let mut cameras: HashMap<u64, CameraChange> = HashMap::new();
        for camera in out.cameras {
            self.host.resend_workspaces.insert(camera.workspace);
            cameras.insert(camera.workspace, camera);
        }
        let mut workspaces: HashSet<u64> = changes.keys().chain(cameras.keys()).copied().collect();
        for ws_id in workspaces.drain() {
            let changes = changes.remove(&ws_id).unwrap_or_default();
            let camera = cameras.remove(&ws_id);
            if let Some(ws) = self.workspace_mut(ws_id) {
                ws.scrolling_mut()
                    .apply(changes, camera.as_ref(), anim, transaction.clone());
            }
        }

        for (id, value) in out.data {
            if let Some(ws) = self
                .workspace_of_window(id)
                .and_then(|ws| self.workspace_mut(ws))
            {
                ws.scrolling_mut().set_window_data(id, value, &layout_name);
            }
        }

        self.apply_timers(out.timers, out.cleared_timers);
        match out.keyboard {
            Some(true) => self.take_keyboard(),
            Some(false) => self.host.keyboard_grabbed = false,
            None => (),
        }
        if let Some(request) = out.focus_follows_mouse {
            self.host.focus_follows_mouse = request.on.then(|| FocusFollowsMouse {
                max_scroll: request.max_scroll.filter(|scroll| scroll.is_finite()),
            });
        }
        if let Some(text) = out.announce {
            self.host.announcement = Some(text);
        }
        self.host.setting_writes.extend(out.settings);

        for (ws_id, window) in out.focus {
            self.host.resend_workspaces.insert(ws_id);
            if let Some(ws) = self.workspace_mut(ws_id) {
                ws.scrolling_mut().focus(window);
            }
        }
        for ws_id in stacked.drain() {
            if let Some(ws) = self.workspace_mut(ws_id) {
                ws.scrolling_mut().stack_by_tree();
            }
        }

        if let Some(name) = out.monitor_focus {
            let output = self.outputs().find(|output| output.name() == name).cloned();
            if let Some(output) = output {
                self.focus_output(&output);
            }
        }
    }

    /// Carries out a change to the workspace structure that the layout asked for.
    fn apply_op(&mut self, op: Op) {
        match op {
            Op::Show { workspace, animate } => {
                let id = WorkspaceId::specific(workspace);
                for mon in self.monitors_mut() {
                    if let Some(idx) = mon.idx_of_ws(id) {
                        mon.activate_workspace(idx);
                        if !animate {
                            mon.workspace_switch = None;
                        }
                        break;
                    }
                }
            }
            Op::MoveWorkspace {
                workspace,
                monitor,
                index,
            } => self.engine_move_workspace(workspace, &monitor, index),
            Op::Rename { workspace, name } => {
                let reference = Some(WorkspaceReference::Id(workspace));
                match name {
                    Some(name) => self.set_workspace_name(name, reference),
                    None => self.unset_workspace_name(reference),
                }
            }
            Op::MoveWindow { window, workspace } => {
                self.host.resend_windows.insert(window);
                self.engine_move_window(window, workspace);
            }
            Op::CreateGroup {
                id,
                windows,
                active,
            } => {
                self.groups.create(id, &windows, Some(active));
            }
            Op::GroupAdd { group, window } => {
                self.groups.add(group, window);
            }
            Op::GroupRemove { group, window } => {
                self.groups.remove(group, window);
            }
            Op::GroupActivate { group, window } => {
                self.groups.activate(group, window);
            }
            Op::DissolveGroup { group } => self.groups.dissolve(group),
            Op::CloseWindow { window } => self.host.closes.push(window),
            Op::Search { scope } => self.start_search(scope),
            Op::EndSearch => self.forget_search(),
        }
    }

    fn engine_move_workspace(&mut self, workspace: u64, monitor: &str, index: Option<usize>) {
        let id = WorkspaceId::specific(workspace);
        let MonitorSet::Normal { monitors, .. } = &mut self.monitor_set else {
            return;
        };
        let Some((from_idx, old_idx)) = monitors
            .iter()
            .enumerate()
            .find_map(|(idx, mon)| Some((idx, mon.idx_of_ws(id)?)))
        else {
            return;
        };
        let Some(to_idx) = monitors.iter().position(|mon| mon.output_name() == monitor) else {
            return;
        };

        if from_idx == to_idx {
            if let Some(index) = index {
                monitors[to_idx].move_workspace_to_idx(old_idx, index);
            }
            return;
        }

        let old_output = monitors[from_idx].output().clone();
        let new_output = monitors[to_idx].output().clone();
        self.move_workspace_to_output_by_id(old_idx, Some(old_output), &new_output);

        if let (Some(index), MonitorSet::Normal { monitors, .. }) = (index, &mut self.monitor_set) {
            if let Some(new_idx) = monitors[to_idx].idx_of_ws(id) {
                monitors[to_idx].move_workspace_to_idx(new_idx, index);
            }
        }
    }

    fn engine_move_window(&mut self, window: u64, workspace: u64) {
        let Some(id) = self.window_by_engine_id(window) else {
            return;
        };
        let target = WorkspaceId::specific(workspace);
        let MonitorSet::Normal { monitors, .. } = &self.monitor_set else {
            return;
        };
        let Some((to_mon, to_idx)) = monitors
            .iter()
            .enumerate()
            .find_map(|(idx, mon)| Some((idx, mon.idx_of_ws(target)?)))
        else {
            return;
        };
        let Some(from_mon) = monitors.iter().position(|mon| mon.has_window(&id)) else {
            return;
        };

        if from_mon == to_mon {
            self.move_to_workspace(Some(&id), to_idx, ActivateWindow::No);
        } else {
            let output = monitors[to_mon].output().clone();
            self.move_to_output(Some(&id), &output, Some(to_idx), ActivateWindow::No);
        }
    }

    /// Mutable access to a workspace by id.
    fn workspace_mut(&mut self, id: u64) -> Option<&mut crate::layout::workspace::Workspace<W>> {
        self.workspaces_mut().find(|ws| ws.id().get() == id)
    }

    /// Id of the workspace that a window of the layout is on.
    fn workspace_of_window(&self, engine_id: u64) -> Option<u64> {
        self.workspaces()
            .find(|(_, _, ws)| ws.scrolling().window_id_of(engine_id).is_some())
            .map(|(_, _, ws)| ws.id().get())
    }

    /// The window that the layout knows by `engine_id`.
    fn window_by_engine_id(&self, engine_id: u64) -> Option<W::Id> {
        self.workspaces()
            .find_map(|(_, _, ws)| ws.scrolling().window_id_of(engine_id).cloned())
    }

    /// Id of a window for the layout, if the layout has it.
    fn engine_id_of(&self, window: &W::Id) -> Option<u64> {
        self.workspaces()
            .find_map(|(_, _, ws)| ws.scrolling().engine_id_of(window))
    }

    /// The outputs whose workspaces show a copy of `window` that the layout draws, which redraw
    /// when the window does, wherever it is.
    pub fn outputs_with_copies_of(&self, window: &W::Id) -> Vec<Output> {
        let Some(id) = self.engine_id_of(window) else {
            return Vec::new();
        };
        self.outputs()
            .filter(|output| {
                self.monitor_for_output(output).is_some_and(|mon| {
                    mon.workspaces
                        .iter()
                        .any(|ws| ws.scrolling().tree().has_copy_of(id))
                })
            })
            .cloned()
            .collect()
    }

    /// The workspace that a node is in the tree of. Windows take what's drawn on them along when
    /// they move, so this looks where the nodes are now.
    fn node_workspace(&self, node: &str) -> Option<u64> {
        let number = || node.get(1..)?.parse::<u64>().ok();
        match node.chars().next()? {
            'r' => number().filter(|id| self.host.workspaces.contains_key(id)),
            'w' => self.workspace_of_window(number()?),
            _ => self
                .workspaces()
                .find(|(_, _, ws)| ws.scrolling().tree().contains(node))
                .map(|(_, _, ws)| ws.id().get()),
        }
    }

    /// Carries out the changes to the nodes that the layout draws. Returns the workspaces whose
    /// trees changed.
    fn apply_tree_ops(&mut self, ops: Vec<TreeOp>) -> HashSet<u64> {
        let mut touched = HashSet::new();
        let mut created: HashMap<String, TreeOp> = HashMap::new();

        for op in ops {
            match op {
                TreeOp::Create { ref id, .. } => {
                    created.insert(id.clone(), op);
                }
                TreeOp::Append {
                    ref parent,
                    ref child,
                    ..
                } => {
                    let Some(to) = self.node_workspace(parent) else {
                        continue;
                    };
                    let from = self.node_workspace(child);
                    let create = created.remove(child);
                    let child = child.clone();

                    // A node that moves to another workspace's tree takes what's under it along.
                    // Windows aren't moved that way: they go with their workspace.
                    let moved = match from.filter(|from| *from != to) {
                        Some(from) if create.is_none() => {
                            let taken = self
                                .workspace_mut(from)
                                .and_then(|ws| ws.scrolling_mut().tree_mut().take(&child));
                            let Some(taken) = taken else {
                                warn!(
                                    "the layout moves {child} to another workspace's tree, \
                                     but there's a window in it"
                                );
                                continue;
                            };
                            touched.insert(from);
                            Some(taken)
                        }
                        _ => None,
                    };

                    let Some(ws) = self.workspace_mut(to) else {
                        continue;
                    };
                    let tree = ws.scrolling_mut().tree_mut();
                    match moved {
                        Some(moved) => {
                            let TreeOp::Append { parent, before, .. } = op else {
                                unreachable!()
                            };
                            tree.put(moved, &parent, before.as_deref());
                        }
                        None => {
                            let ops: Vec<Value> = create
                                .into_iter()
                                .chain([op])
                                .map(|op| to_value(&op))
                                .collect();
                            if let Err(err) = tree.apply(&ops) {
                                warn!("error in the nodes that the layout draws: {err}");
                            }
                        }
                    }
                    touched.insert(to);
                }
                TreeOp::Set { ref id, .. } => {
                    let Some(ws) = self
                        .node_workspace(id)
                        .and_then(|ws| self.workspace_mut(ws))
                    else {
                        continue;
                    };
                    if let Err(err) = ws.scrolling_mut().tree_mut().apply(&[to_value(&op)]) {
                        warn!("error in the nodes that the layout draws: {err}");
                    }
                }
                TreeOp::Remove { ref id } => {
                    let Some(workspace) = self.node_workspace(id) else {
                        continue;
                    };
                    let Some(ws) = self.workspace_mut(workspace) else {
                        continue;
                    };
                    if let Err(err) = ws.scrolling_mut().tree_mut().apply(&[to_value(&op)]) {
                        warn!("error in the nodes that the layout draws: {err}");
                    }
                    touched.insert(workspace);
                }
            }
        }
        touched
    }

    /// Starts and cancels the timers that the layout asked for. Beyond the limit, timers aren't
    /// started, whatever the layout asks.
    fn apply_timers(&mut self, started: Vec<TimerStart>, cleared: Vec<u64>) {
        let instance = self.host.instance;
        for id in cleared {
            if self.host.timers.remove(&id) {
                self.host
                    .timer_requests
                    .push(TimerRequest::Cancel { instance, id });
            }
        }
        for timer in started {
            if self.host.timers.len() >= MAX_TIMERS {
                warn!("the layout engine has {MAX_TIMERS} timers waiting, ignoring more");
                break;
            }
            if self.host.timers.insert(timer.id) {
                self.host.timer_requests.push(TimerRequest::Start {
                    instance,
                    id: timer.id,
                    delay: Duration::from_millis(timer.ms.min(MAX_TIMER_DELAY_MS)),
                });
            }
        }
    }

    /// What bento's event loop is to do about the layout's timers since it last asked.
    pub fn take_timer_requests(&mut self) -> Vec<TimerRequest> {
        std::mem::take(&mut self.host.timer_requests)
    }

    /// Tells the layout that a timer came due. Nothing happens if it was cleared, or the instance
    /// of the layout that started it is gone.
    pub fn fire_engine_timer(&mut self, instance: u64, id: u64) {
        let current = self.host.generation != 0 && self.host.generation == engine::generation();
        if instance != self.host.instance || !current || !self.host.timers.remove(&id) {
            return;
        }
        queue(json!({ "type": "timer", "id": id }));
        self.flush_engine();
    }

    /// Whether windows get focus when the pointer comes onto them, as the layout asks.
    pub fn focus_follows_mouse(&self) -> Option<FocusFollowsMouse> {
        self.host.focus_follows_mouse
    }

    /// Whether the layout holds the keyboard: keys go to it and not to the apps.
    pub fn keyboard_grabbed(&self) -> bool {
        self.host.keyboard_grabbed && self.host.generation == engine::generation()
    }

    /// Tells the layout who has the keyboard focus. It can't take the keyboard from anyone but the
    /// layout's own windows, and loses it when the focus goes elsewhere.
    pub fn set_keyboard_owner(&mut self, owner: KeyboardOwner) {
        if self.host.keyboard_owner == owner {
            return;
        }
        self.host.keyboard_owner = owner;
        match owner {
            KeyboardOwner::Layout => (),
            KeyboardOwner::LockScreen => self.release_keyboard(KeyboardRelease::Lock),
            KeyboardOwner::Other => self.release_keyboard(KeyboardRelease::Focus),
        }
        // It's told that it can or can't take the keyboard.
        self.flush_engine();
    }

    /// Whether the layout can take the keyboard: its windows have the focus, and no search has
    /// the keys, since the keyboard has one owner at a time.
    fn keyboard_available(&self) -> bool {
        self.host.keyboard_owner == KeyboardOwner::Layout && !self.search_active()
    }

    /// The layout takes the keyboard, if the layout's windows have the focus.
    fn take_keyboard(&mut self) {
        if self.host.keyboard_grabbed {
            return;
        }
        // A search that has the keys keeps them.
        if self.search_active() {
            self.queue_keyboard_release(KeyboardRelease::Focus);
            return;
        }
        match self.host.keyboard_owner {
            KeyboardOwner::Layout => self.host.keyboard_grabbed = true,
            // It took the keyboard after being told it can, and bento's focus moved since.
            KeyboardOwner::LockScreen => self.queue_keyboard_release(KeyboardRelease::Lock),
            KeyboardOwner::Other => self.queue_keyboard_release(KeyboardRelease::Focus),
        }
    }

    pub(in crate::layout) fn queue_keyboard_release(&mut self, why: KeyboardRelease) {
        self.host.keyboard_grabbed = false;
        queue_unsilenced(json!({ "type": "keyboardrelease", "reason": why.reason() }));
    }

    /// Takes the keyboard back from the layout, which is told why. Does nothing if it doesn't hold
    /// it.
    pub fn release_keyboard(&mut self, why: KeyboardRelease) {
        if self.keyboard_grabbed() {
            self.queue_keyboard_release(why);
            self.flush_engine();
        }
    }

    /// Gives a key to the layout, which holds the keyboard. Escape that it doesn't handle gives the
    /// keyboard back to the apps.
    pub fn engine_key(&mut self, key: EngineKey) {
        if !self.keyboard_grabbed() {
            return;
        }
        let kind = if key.pressed { "keydown" } else { "keyup" };
        let action = key.action.as_ref().and_then(|(name, args)| {
            let declared = engine::action_args(name)?;
            Some(json!({ "name": name, "args": self.action_args(&declared, args) }))
        });
        let event = json!({
            "type": kind,
            "key": key.name,
            "text": key.text,
            "modifiers": modifiers_json(key.modifiers),
            "repeat": key.repeat,
            "action": action,
        });
        let verdict = self.engine_verdict(event).unwrap_or_default();
        if key.pressed && key.name == "Escape" && !verdict.prevented {
            self.release_keyboard(KeyboardRelease::Escape);
        }
    }

    /// Tells the layout the modifiers held (shift, ctrl, alt, super) if they changed.
    pub fn set_modifiers(&mut self, modifiers: [bool; 4]) {
        self.host.modifiers = modifiers;
        if self.host.modifiers_told == modifiers {
            return;
        }
        self.host.modifiers_told = modifiers;
        queue(json!({ "type": "modifierschange", "modifiers": modifiers_json(modifiers) }));
        self.flush_engine();
    }

    /// What the layout last asked a screen reader to say, if it hasn't been said.
    pub fn take_engine_announcement(&mut self) -> Option<String> {
        self.host.announcement.take()
    }

    /// The layout's settings that it wrote, by name, for bento to write to its file.
    pub fn take_engine_setting_writes(&mut self) -> Vec<(String, serde_json::Value)> {
        std::mem::take(&mut self.host.setting_writes)
    }

    /// Whether the layout's exposed state changed since this was last called.
    pub fn take_engine_state_changed(&mut self) -> bool {
        std::mem::take(&mut self.host.state_changed)
    }

    /// Engine id of the focused window, if the layout has it: not a floating one.
    pub(in crate::layout) fn focused_engine_window(&self) -> Option<u64> {
        let ws = self.active_workspace()?;
        if ws.floating_is_active() {
            return None;
        }
        ws.scrolling().active_engine_id()
    }

    /// Runs one of the layout's actions, from a bind in its file or `layout-action`, for `window`
    /// or the focused window. Only actions the layout declares reach it, and only for a window it
    /// places. Arguments are converted to the types it declared, and arguments left out get their
    /// defaults.
    pub fn layout_action(&mut self, name: &str, args: &[TilingOption], window: Option<&W::Id>) {
        let Some(declared) = engine::action_args(name) else {
            return;
        };
        let values = self.action_args(&declared, args);
        let window = match window {
            Some(window) => match self.engine_id_of(window) {
                Some(id) => Some(id),
                None => return,
            },
            None => self.focused_engine_window(),
        };
        let event = json!({ "type": "action", "name": name, "args": values, "window": window });
        self.engine_event(event);
    }

    fn action_args(&self, declared: &[LayoutEngineActionArg], args: &[TilingOption]) -> Vec<Value> {
        let convert = |i: usize, arg: &TilingOption| match declared.get(i).and_then(|a| a.r#type) {
            Some(LayoutEngineActionArgType::Size) => {
                engine::size_arg(arg).map_or_else(|| option_json(arg), size_change_json)
            }
            Some(LayoutEngineActionArgType::Workspace) => {
                self.workspace_arg(arg).map_or(Value::Null, |id| json!(id))
            }
            Some(LayoutEngineActionArgType::Monitor) => match arg {
                TilingOption::String(name) if self.outputs().any(|o| o.name() == *name) => {
                    json!(name)
                }
                _ => Value::Null,
            },
            _ => option_json(arg),
        };

        let mut values: Vec<Value> = args
            .iter()
            .enumerate()
            .map(|(i, arg)| convert(i, arg))
            .collect();
        for (i, arg) in declared.iter().enumerate().skip(args.len()) {
            let Some(default) = &arg.default else {
                break;
            };
            let default = match default {
                LayoutEngineOptionValue::Boolean(value) => TilingOption::Bool(*value),
                LayoutEngineOptionValue::Number(value) => TilingOption::Number(*value),
                LayoutEngineOptionValue::String(value) => TilingOption::String(value.clone()),
                // Action arguments are single values; only settings are lists or gradients.
                LayoutEngineOptionValue::Gradient(_)
                | LayoutEngineOptionValue::List(_)
                | LayoutEngineOptionValue::Group(_) => break,
            };
            values.push(convert(i, &default));
        }
        values
    }

    /// Id of the workspace that an action argument names: an index on the focused monitor,
    /// counting from 1, where one past the end means the last workspace, or a name.
    fn workspace_arg(&self, arg: &TilingOption) -> Option<u64> {
        match arg {
            TilingOption::Number(index) => {
                let monitor = self.active_monitor_ref()?;
                let last = monitor.workspaces.len().checked_sub(1)?;
                let idx = ((*index as i64).max(1) as usize - 1).min(last);
                Some(monitor.workspaces[idx].id().get())
            }
            TilingOption::String(name) => self
                .find_workspace_by_name(name)
                .map(|(_, ws)| ws.id().get()),
            TilingOption::Bool(_)
            | TilingOption::Gradient(_)
            | TilingOption::Pin(_)
            | TilingOption::Group(_)
            | TilingOption::Record(_) => None,
        }
    }

    /// Asks the layout whether something may focus a window, like a click or an app. Returns
    /// whether the layout prevented it: otherwise bento shows the window's workspace, focuses
    /// its monitor and focuses the window.
    pub(in crate::layout) fn activate_prevented(&mut self, window: &W::Id) -> bool {
        let Some(id) = self.engine_id_of(window) else {
            return false;
        };
        self.engine_verdict(json!({ "type": "activaterequest", "id": id }))
            .is_some_and(|verdict| verdict.prevented)
    }

    /// Starts an interactive resize of a tiled window, if the layout allows it.
    pub(in crate::layout) fn tiling_resize_begin(
        &mut self,
        window: W::Id,
        edges: ResizeEdge,
    ) -> bool {
        let Some(ws_id) = self
            .workspaces()
            .find(|(_, _, ws)| ws.scrolling().has_window(&window))
            .map(|(_, _, ws)| ws.id().get())
        else {
            return false;
        };
        let Some(id) = self
            .workspace_mut(ws_id)
            .and_then(|ws| ws.scrolling_mut().interactive_resize_begin(window, edges))
        else {
            return false;
        };

        let event = json!({
            "type": "resizebegin",
            "id": id,
            "edges": {
                "left": edges.contains(ResizeEdge::LEFT),
                "right": edges.contains(ResizeEdge::RIGHT),
                "top": edges.contains(ResizeEdge::TOP),
                "bottom": edges.contains(ResizeEdge::BOTTOM),
            },
            "delta": Xy { x: 0., y: 0. },
        });
        let verdict = self.engine_verdict(event).unwrap_or_default();
        if verdict.handled && !verdict.prevented {
            return true;
        }
        if let Some(ws) = self.workspace_mut(ws_id) {
            ws.scrolling_mut().interactive_resize_cancel();
        }
        false
    }

    /// Tells the layout about a double click on a window's resize edge.
    pub fn edge_double_click(&mut self, window: &W::Id, edges: ResizeEdge) {
        let Some(id) = self.engine_id_of(window) else {
            return;
        };
        let event = json!({
            "type": "edgedoubleclick",
            "id": id,
            "edges": {
                "left": edges.contains(ResizeEdge::LEFT),
                "right": edges.contains(ResizeEdge::RIGHT),
                "top": edges.contains(ResizeEdge::TOP),
                "bottom": edges.contains(ResizeEdge::BOTTOM),
            },
        });
        self.engine_event(event);
    }

    /// Tells the layout that `window` asks to be minimized, if the layout minimizes windows.
    pub fn request_minimize(&mut self, window: &W::Id) {
        if !engine::minimize_enabled() {
            return;
        }
        let Some(ws) = self
            .workspaces()
            .map(|(_, _, ws)| ws)
            .find(|ws| ws.scrolling().has_window(window))
        else {
            return;
        };
        ws.scrolling()
            .queue_window_event(window, "minimizerequest", json!({}));
        self.flush_engine();
    }

    /// Tells the layout that a window asks to float, when floating is off.
    pub(in crate::layout) fn queue_float_request(
        &self,
        window: &W::Id,
        reason: &str,
        parent: Option<&W::Id>,
    ) {
        let Some(ws) = self
            .workspaces()
            .map(|(_, _, ws)| ws)
            .find(|ws| ws.scrolling().has_window(window))
        else {
            return;
        };
        let parent = parent.and_then(|parent| self.engine_id_of(parent));
        // The size the window has, which for one that just opened is the size it asked for.
        let size = ws
            .scrolling()
            .tiles()
            .find(|tile| tile.window().id() == window)
            .map(|tile| tile.window().size())
            .filter(|size| size.w > 0 && size.h > 0)
            .map(|size| (size.w, size.h));
        ws.scrolling().queue_window_event(
            window,
            "floatrequest",
            json!({
                "reason": reason,
                "parent": parent,
                "size": size.map(|(w, h)| Wh { w: f64::from(w), h: f64::from(h) }),
            }),
        );
    }

    /// Delivers a pointer event to a node that the layout draws, which bubbles to its parents.
    /// `pointer` is on the workspace's canvas, `button` is 1, 2 or 3 for the left, middle and right
    /// button, and 0 for events that aren't about one.
    ///
    /// A press can make the layout begin a move or resize, which the caller takes afterwards with
    /// [`Layout::take_node_grab`].
    #[allow(clippy::too_many_arguments)]
    pub fn node_pointer_event(
        &mut self,
        node: &str,
        event: &str,
        pointer: Point<f64, Logical>,
        button: u8,
        modifiers: [bool; 4],
        delta: Point<f64, Logical>,
    ) {
        if event == "pointerdown" {
            self.host.grab = None;
        }
        self.engine_event(json!({
            "type": "pointer",
            "node": node,
            "event": event,
            "pointer": Xy::from_point(pointer),
            "button": button,
            "modifiers": modifiers_json(modifiers),
            "delta": Xy::from_point(delta),
        }));
    }

    /// The windows that the layout asked to close since bento last took them, for bento to ask
    /// their apps, as its own close action does.
    pub fn take_closes(&mut self) -> Vec<W::Id> {
        std::mem::take(&mut self.host.closes)
            .into_iter()
            .filter_map(|window| self.window_by_engine_id(window))
            .collect()
    }

    /// The move or resize that the layout began while it handled the last press on one of its
    /// nodes, if it did. The input code starts the same grab as for a client's request, and the
    /// layout hears about it as for any move or resize with the pointer.
    pub fn take_node_grab(&mut self) -> Option<NodeGrab<W::Id>> {
        match self.host.grab.take()? {
            Grab::Move { window } => Some(NodeGrab::Move(self.window_by_engine_id(window)?)),
            Grab::Resize { window, edges } => Some(NodeGrab::Resize {
                window: self.window_by_engine_id(window)?,
                edges: edges.to_resize_edge(),
            }),
        }
    }

    /// Tells the layout that the pointer is on the node `hit`, or on none, so that the nodes it
    /// left get `pointerleave` and the ones it entered get `pointerenter`.
    pub fn node_hover(&mut self, hit: Option<&NodeHit>, modifiers: [bool; 4]) {
        let mut events = Vec::new();
        for ws in self.workspaces_mut() {
            let id = ws.id().get();
            let over = hit
                .filter(|hit| hit.workspace == id)
                .map(|hit| (hit.node.as_str(), hit.pos));
            events.extend(ws.scrolling_mut().pointer_over(over));
        }

        for (node, event, pointer) in events {
            self.node_pointer_event(&node, event, pointer, 0, modifiers, Point::from((0., 0.)));
        }
    }

    /// Tells the layout that the pointer moved, and is on the node `hit` or on none.
    pub fn node_pointer_moved(&mut self, hit: Option<&NodeHit>, modifiers: [bool; 4]) {
        self.node_hover(hit, modifiers);
        if let Some(hit) = hit {
            self.node_pointer_event(
                &hit.node,
                "pointermove",
                hit.pos,
                0,
                modifiers,
                Point::from((0., 0.)),
            );
        }
    }

    /// Tells the layout where a dragged window, or what an app drags, moved to since the last
    /// frame, if it did. The pointer can move many times a frame, and only where it is when the
    /// frame is drawn shows, so the layout hears about it once a frame rather than with every
    /// motion.
    pub fn send_drag_move(&mut self) {
        let drag = self.host.drag.as_mut().and_then(|drag| drag.pending.take());
        let dnd = self.host.dnd.as_mut().and_then(|dnd| dnd.pending.take());
        if drag.is_none() && dnd.is_none() {
            return;
        }
        drag.into_iter().chain(dnd).for_each(queue);
        self.flush_engine();
    }

    /// Tells the layout that an app started dragging something, like a file.
    pub(in crate::layout) fn begin_dnd(&mut self) {
        queue(json!({ "type": "dndstart" }));
        self.host.dnd = Some(Drag {
            last: Value::Null,
            pending: None,
        });
    }

    /// Notes where the pointer dragging what an app drags is now, for the layout to hear with
    /// the next frame.
    pub(in crate::layout) fn update_dnd(&mut self) {
        let Some(event) = self.dnd_move() else {
            return;
        };
        if let Some(dnd) = &mut self.host.dnd {
            if dnd.last != event {
                // It waits for the next frame, see `send_drag_move`.
                dnd.last = event.clone();
                dnd.pending = Some(event);
            }
        }
    }

    /// Tells the layout that what an app dragged was dropped or the drag was cancelled, after the
    /// move it hasn't heard yet.
    pub(in crate::layout) fn end_dnd(&mut self) {
        let Some(dnd) = self.host.dnd.take() else {
            return;
        };
        if let Some(event) = dnd.pending {
            queue(event);
        }
        queue(json!({ "type": "dndend" }));
    }

    /// Notes where the pointer dragging one of the layout's windows is now, for the layout to
    /// hear with the next frame.
    pub(in crate::layout) fn update_drag(&mut self) {
        let Some(event) = self.drag_move() else {
            return;
        };
        match &mut self.host.drag {
            Some(drag) if drag.last == event => (),
            Some(drag) => {
                // It waits for the next frame, see `send_drag_move`.
                drag.last = event.clone();
                drag.pending = Some(event);
            }
            None => {
                self.host.drag = Some(Drag {
                    last: event.clone(),
                    pending: Some(event),
                });
            }
        }
    }

    /// Tells the layout that the drag of `window` ended, dropped or cancelled, after the move it
    /// hasn't heard yet.
    pub(in crate::layout) fn end_drag(&mut self, window: &W::Id, dropped: bool) {
        if let Some(event) = self.host.drag.take().and_then(|drag| drag.pending) {
            queue(event);
        }
        let Some(id) = self.engine_id_of(window) else {
            return;
        };
        queue(json!({ "type": "dragend", "id": id, "dropped": dropped }));
    }

    /// Forgets the drag of a window that is no longer the layout's.
    pub(in crate::layout) fn forget_drag(&mut self) {
        self.host.drag = None;
    }

    /// Where the pointer dragging one of the layout's windows is: the workspace under it, and its
    /// position on that workspace's canvas, or neither, like between workspaces in the overview.
    fn drag_move(&self) -> Option<Value> {
        let Some(InteractiveMoveState::Engine {
            window_id,
            output,
            pointer_pos_within_output,
        }) = &self.interactive_move
        else {
            return None;
        };
        let id = self.engine_id_of(window_id)?;
        let over = self.workspace_point(output, *pointer_pos_within_output);
        Some(json!({
            "type": "dragmove",
            "id": id,
            "workspace": over.map(|(ws, _)| ws),
            "pointer": over.map(|(_, pos)| Xy::from_point(pos)),
        }))
    }

    /// Where the pointer dragging what an app drags is, as the layout hears it.
    fn dnd_move(&self) -> Option<Value> {
        let dnd = self.dnd.as_ref()?;
        let over = self.workspace_point(&dnd.output, dnd.pointer_pos_within_output);
        Some(json!({
            "type": "dndmove",
            "workspace": over.map(|(ws, _)| ws),
            "pointer": over.map(|(_, pos)| Xy::from_point(pos)),
        }))
    }

    /// The workspace under a point on `output`, and where the point is on its canvas.
    fn workspace_point(
        &self,
        output: &Output,
        pos_within_output: Point<f64, Logical>,
    ) -> Option<(u64, Point<f64, Logical>)> {
        let mon = self.monitor_for_output(output)?;
        let (InsertWorkspace::Existing(ws_id), geo) = mon.insert_position(pos_within_output) else {
            return None;
        };
        let ws = mon.workspaces.iter().find(|ws| ws.id() == ws_id)?;
        let pos = (pos_within_output - geo.loc).downscale(mon.overview_zoom());
        Some((ws_id.get(), ws.scrolling().canvas_pos(pos)))
    }
}
