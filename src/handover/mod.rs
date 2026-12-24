//! Updating bento in place: the running image hands over what should outlive it and execs another
//! build of bento, which carries on with it.
//!
//! What's handed over is the logind session, so the screen and input stay with bento throughout
//! and the VT never drops to text mode, and the apps, which stay connected without noticing: see
//! [`recorder`] for how bento keeps what it needs to rebuild them, and `replay` for how the new
//! image does.
//!
//! The handover travels as JSON in a memfd, named by `BENTO_HANDOVER_FD`. The previous image's
//! binary stays open under `BENTO_HANDOVER_PREVIOUS_EXE`: when the new build panics, it hands
//! everything back to the previous one instead of ending the session. That includes what it hasn't
//! taken in yet, which goes back as it came. An image that is itself a fall-back has nothing to
//! fall back to, so two broken builds can't bounce between each other.
//!
//! Builds whose handover formats differ convert between them: see [`format`]. Before the exec,
//! the new build reads the very handover it's about to get, and when it can't, everything goes
//! back where it was and bento carries on as it is.

pub mod format;
mod libwayland;
pub mod recorder;
mod replay;
mod wire;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{c_char, CString, OsString};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};
use std::thread::{self, ThreadId};
use std::time::Duration;
use std::{env, process};

use anyhow::{bail, ensure, Context};
use serde::{Deserialize, Serialize};
use smithay::backend::input::InputTime;
use smithay::desktop::PopupKind;
use smithay::input::pointer::MotionEvent;
use smithay::reexports::rustix::fs::{memfd_create, open, MemfdFlags, Mode, OFlags};
use smithay::reexports::rustix::io::{fcntl_dupfd_cloexec, fcntl_getfd, fcntl_setfd, FdFlags};
use smithay::reexports::wayland_server::backend::{ClientId, Credentials};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource;
use smithay::utils::{Serial, SERIAL_COUNTER};

use self::recorder::{ClientInfo, Record, Recorder};
use self::replay::Arriving;
use crate::backend::logind::{InheritedSession, LogindSession, SessionHandover};
use crate::backend::Backend;
use crate::layout::SavedMonitor;
use crate::niri::{Niri, State};
use crate::utils::spawning::restore_nofile_rlimit;
use crate::utils::xwayland::satellite::SatelliteHandover;
use crate::utils::xwayland::X11Parts;

const FD_VAR: &str = "BENTO_HANDOVER_FD";
const PREVIOUS_EXE_VAR: &str = "BENTO_HANDOVER_PREVIOUS_EXE";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Handover {
    version: u32,
    session: Option<InheritedSession>,
    clients: Vec<InheritedClient>,
    /// The Wayland socket's name, which the apps started later look for.
    wayland_socket: Option<String>,
    /// The latest serial handed out, which the new image goes past.
    serial: u32,
    placement: Placement,
    x11: Option<InheritedX11>,
}

impl Handover {
    /// Gathers what's handed over, recording its descriptors by number. They still close on exec
    /// until [`Handover::survive_exec`].
    fn new(
        session: Option<SessionHandover>,
        clients: Vec<Arriving>,
        wayland_socket: Option<String>,
        serial: u32,
        placement: Placement,
        x11: Option<SatelliteHandover>,
    ) -> Self {
        Self {
            version: format::VERSION,
            session: session.map(SessionHandover::into_inherited),
            clients: clients.into_iter().map(into_inherited).collect(),
            wayland_socket,
            serial,
            placement,
            x11: x11.map(x11_into_inherited),
        }
    }

    /// Lets the descriptors survive the exec.
    fn survive_exec(&self) -> anyhow::Result<()> {
        if let Some(session) = &self.session {
            session
                .survive_exec()
                .map_err(|err| anyhow::anyhow!("{err}"))?;
        }
        let clients = self
            .clients
            .iter()
            .flat_map(|app| [app.socket].into_iter().chain(app.fds.iter().copied()));
        let x11 = self
            .x11
            .iter()
            .flat_map(|x11| [x11.unix_fd].into_iter().chain(x11.abstract_fd));
        for fd in clients.chain(x11) {
            // SAFETY: Handover::new recorded the descriptor, which nothing else owns.
            fcntl_setfd(unsafe { BorrowedFd::borrow_raw(fd) }, FdFlags::empty())?;
        }
        Ok(())
    }
}

/// The X11 display and the xwayland-satellite serving it, whose descriptors survive an exec.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct InheritedX11 {
    display_name: String,
    abstract_fd: Option<RawFd>,
    unix_fd: RawFd,
    unix_path: String,
    lock_path: String,
    running: Option<u32>,
}

fn x11_into_inherited(handover: SatelliteHandover) -> InheritedX11 {
    let x11 = handover.x11;
    InheritedX11 {
        display_name: x11.display_name,
        abstract_fd: x11.abstract_fd.map(std::os::fd::IntoRawFd::into_raw_fd),
        unix_fd: std::os::fd::IntoRawFd::into_raw_fd(x11.unix_fd),
        unix_path: x11.unix_path,
        lock_path: x11.lock_path,
        running: handover.running,
    }
}

/// # Safety
///
/// As for `from_inherited`.
unsafe fn x11_from_inherited(x11: InheritedX11) -> SatelliteHandover {
    let take = |fd: RawFd| {
        // SAFETY: the caller vouches for the descriptor.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let _ = fcntl_setfd(&fd, FdFlags::CLOEXEC);
        fd
    };
    SatelliteHandover {
        x11: X11Parts {
            display_name: x11.display_name,
            abstract_fd: x11.abstract_fd.map(take),
            unix_fd: take(x11.unix_fd),
            unix_path: x11.unix_path,
            lock_path: x11.lock_path,
        },
        running: x11.running,
    }
}

/// Where the windows were, for a restart to put them back.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    /// The layout engine's state, which a new instance of the same engine picks up.
    engine: Option<(String, serde_json::Value)>,
    monitors: Vec<SavedMonitor>,
    /// The window with the keyboard.
    focused: Option<u64>,
}

/// A window, as a restart saves it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedWindow {
    /// Its `xdg_toplevel`'s id, in its app.
    pub toplevel: u32,
    pub id: u64,
    /// What its tile had for the layout engine: the id the engine's saved state names it by, and
    /// what the engine stored on it.
    pub engine: crate::layout::tile::EngineTile,
    pub workspace: u64,
    pub floating: bool,
}

/// An app whose descriptors survive an exec, under the numbers recorded here.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct InheritedClient {
    socket: RawFd,
    fds: Vec<RawFd>,
    credentials: Option<(i32, u32, u32)>,
    info: ClientInfo,
    record: Record,
    windows: Vec<SavedWindow>,
}

fn into_inherited(app: Arriving) -> InheritedClient {
    InheritedClient {
        socket: std::os::fd::IntoRawFd::into_raw_fd(app.socket),
        fds: app
            .fds
            .into_iter()
            .map(std::os::fd::IntoRawFd::into_raw_fd)
            .collect(),
        credentials: app.credentials,
        info: app.info,
        record: app.record,
        windows: app.windows,
    }
}

/// # Safety
///
/// The descriptors must be the ones `into_inherited` recorded, in this image or one that exec'd
/// it, and owned by nothing else in it.
unsafe fn from_inherited(app: InheritedClient) -> Arriving {
    let take = |fd: RawFd| {
        // SAFETY: the caller vouches for the descriptor.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let _ = fcntl_setfd(&fd, FdFlags::CLOEXEC);
        fd
    };
    Arriving {
        socket: take(app.socket),
        fds: app.fds.into_iter().map(take).collect(),
        credentials: app.credentials,
        info: app.info,
        record: app.record,
        windows: app.windows,
    }
}

/// The command line and environment bento started with, before it changed its own.
struct Startup {
    args: Vec<OsString>,
    env: Vec<(OsString, OsString)>,
}

static STARTUP: OnceLock<Startup> = OnceLock::new();
/// Whether this image carries on from one that handed over to it.
static RESUMED: AtomicBool = AtomicBool::new(false);
/// The version of the handover this image got, which the previous build reads: what a fall-back
/// to it writes.
static RECEIVED_VERSION: Mutex<u32> = Mutex::new(format::VERSION);
/// The session the previous image handed over, until the TTY backend takes it.
static RECEIVED_SESSION: Mutex<Option<SessionHandover>> = Mutex::new(None);
/// The previous image's binary, to fall back to.
static PREVIOUS_EXE: Mutex<Option<OwnedFd>> = Mutex::new(None);
/// The credentials of apps carried over: libwayland only knows the replay's connection's.
#[allow(clippy::type_complexity)]
static CREDENTIALS: Mutex<Option<HashMap<ClientId, (i32, u32, u32)>>> = Mutex::new(None);
/// The thread bento runs on, the only one whose panics end it.
static MAIN_THREAD: OnceLock<ThreadId> = OnceLock::new();

thread_local! {
    /// The session this image runs, for handing it back after a panic.
    static LIVE_SESSION: RefCell<Option<LogindSession>> = const { RefCell::new(None) };
    /// The recorder of this image's apps, for handing them back after a panic.
    static LIVE_RECORDER: Cell<Option<&'static Recorder>> = const { Cell::new(None) };
    /// The IPC socket this image made, for removing it after a panic.
    static LIVE_IPC_SOCKET: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    /// What the previous image handed over for the apps, until they all carry on here.
    static ARRIVAL: RefCell<Option<Arrival>> = const { RefCell::new(None) };
    /// The X11 display the previous image handed over, until xwayland-satellite's setup takes it.
    static RECEIVED_X11: RefCell<Option<SatelliteHandover>> = const { RefCell::new(None) };
}

/// The apps the previous image handed over, and what they need to carry on here.
struct Arrival {
    /// The apps whose own sockets haven't taken over from their replays' connections yet. Nothing
    /// has read from those sockets or written to them, so these can still go back as they came.
    clients: Vec<Rc<Arriving>>,
    /// Where the windows were of the apps that carry on here already, by their libwayland client.
    carried: HashMap<usize, Vec<SavedWindow>>,
    /// The previous image's Wayland socket name and latest serial.
    wayland_socket: Option<String>,
    serial: u32,
    placement: Placement,
}

/// Remembers how bento started, so that the next build starts the same way. Call it first thing,
/// before bento changes its environment.
pub fn remember_startup() {
    let env = env::vars_os()
        .filter(|(name, _)| name != FD_VAR && name != PREVIOUS_EXE_VAR)
        .collect();
    let _ = STARTUP.set(Startup {
        args: env::args_os().collect(),
        env,
    });
}

/// Takes in what the previous image handed over, when an update started this one.
///
/// When the handover can't be read, this hands it back to the previous build, and returns only if
/// that fails too.
pub fn receive() {
    let Some(memfd) = take_fd_var(FD_VAR) else {
        return;
    };
    RESUMED.store(true, Ordering::Relaxed);
    if let Some(exe) = take_fd_var(PREVIOUS_EXE_VAR) {
        *PREVIOUS_EXE.lock().unwrap() = Some(exe);
    }

    let handover = match read_handover(&memfd) {
        Ok((handover, version)) => {
            *RECEIVED_VERSION.lock().unwrap() = version;
            handover
        }
        Err(err) => {
            error!("error reading what the previous bento handed over: {err:#}");
            let exe = PREVIOUS_EXE.lock().unwrap().take();
            if let Some(exe) = exe {
                let err = exec(Target::Fd(&exe), &memfd, None);
                error!("error handing back to the previous bento: {err}");
            }
            return;
        }
    };

    if let Some(session) = handover.session {
        // SAFETY: the previous image made these descriptors survive the exec for this image, and
        // nothing else here knows about them.
        match unsafe { session.into_handover() } {
            Ok(session) => *RECEIVED_SESSION.lock().unwrap() = Some(session),
            Err(err) => error!("error taking the handed-over session: {err}"),
        }
    }
    // SAFETY: as for the session.
    let clients = handover
        .clients
        .into_iter()
        .map(|app| Rc::new(unsafe { from_inherited(app) }))
        .collect();
    let x11 = handover.x11.map(|x11| unsafe { x11_from_inherited(x11) });
    set_arrival(
        Arrival {
            clients,
            carried: HashMap::new(),
            wayland_socket: handover.wayland_socket,
            serial: handover.serial,
            placement: handover.placement,
        },
        x11,
    );
    info!("carrying on from the previous bento");
}

fn set_arrival(arrival: Arrival, x11: Option<SatelliteHandover>) {
    ARRIVAL.set(Some(arrival));
    RECEIVED_X11.set(x11);
}

/// The X11 display and xwayland-satellite the previous image handed over.
pub fn take_satellite() -> Option<SatelliteHandover> {
    RECEIVED_X11.take()
}

/// The Wayland socket name the previous image used, for this one to take again.
pub fn socket_name() -> Option<String> {
    ARRIVAL.with_borrow(|arrival| arrival.as_ref()?.wayland_socket.clone())
}

/// Notes that `app`'s own socket took over, as `client`: from now on, the recorder has what a
/// panic hands back of it, except for where its windows were.
fn carried_over(app: &Rc<Arriving>, client: *mut libwayland::Client) {
    ARRIVAL.with_borrow_mut(|arrival| {
        if let Some(arrival) = arrival {
            arrival.clients.retain(|other| !Rc::ptr_eq(other, app));
            arrival.carried.insert(client as usize, app.windows.clone());
        }
    });
}

/// Records the IPC socket this image made, for removing it after a panic.
pub fn set_live_ipc_socket(path: PathBuf) {
    LIVE_IPC_SOCKET.set(Some(path));
}

/// Records the recorder of this image's apps, for handing them back after a panic.
pub fn set_live_recorder(recorder: &'static Recorder) {
    LIVE_RECORDER.with(|live| live.set(Some(recorder)));
}

/// The credentials of an app carried over from the previous image.
pub fn credentials(client: &ClientId) -> Option<Credentials> {
    let credentials = CREDENTIALS.lock().unwrap();
    let &(pid, uid, gid) = credentials.as_ref()?.get(client)?;
    Some(Credentials { pid, uid, gid })
}

fn set_credentials(client: ClientId, credentials: (i32, u32, u32)) {
    CREDENTIALS
        .lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .insert(client, credentials);
}

/// Carries the apps the previous image handed over into this one. Call it once the backend has
/// its monitors, before the event loop runs.
pub fn restore_clients(event_loop: &mut calloop::EventLoop<'static, State>, state: &mut State) {
    restore(event_loop, state);
}

fn restore(
    event_loop: &mut calloop::EventLoop<'static, State>,
    state: &mut State,
) -> Vec<smithay::reexports::wayland_server::Client> {
    // The arrival itself stays, for a panic to hand back what hasn't carried on here yet.
    let arrival = ARRIVAL.with_borrow(|arrival| {
        let arrival = arrival.as_ref()?;
        Some((
            arrival.clients.clone(),
            arrival.serial,
            arrival.placement.clone(),
        ))
    });
    let Some((arriving, serial, placement)) = arrival else {
        return Vec::new();
    };
    let count = arriving.len();
    if count == 0 {
        ARRIVAL.set(None);
        return Vec::new();
    }
    state
        .niri
        .layout
        .restore_named_workspace_ids(&placement.monitors);
    let saved_windows: Vec<SavedWindow> = arriving
        .iter()
        .flat_map(|app| app.windows.iter().cloned())
        .collect();
    state.niri.restoring_workspaces = placement.monitors.clone();
    let outputs = replay::probe_outputs(event_loop, state);
    let mut replayed = Vec::new();
    for app in arriving {
        let name = app_name(app.credentials);
        match replay::replay(event_loop, state, app, &outputs) {
            Ok(app) => replayed.push(app),
            Err(err) => warn!("couldn't carry {name} over: {err}"),
        }
    }
    replay::retarget_configures(state, &mut replayed, serial);
    replay::forget_focus(state);
    #[cfg(test)]
    if let Some(hook) = BEFORE_SWAP.with(|hook| hook.borrow_mut().take()) {
        hook(event_loop, state);
    }
    let mut apps = Vec::new();
    for app in replayed {
        match replay::swap_in(state, app) {
            Ok(app) => apps.push(app),
            Err(err) => warn!("couldn't carry an app over: {err}"),
        }
        #[cfg(test)]
        if let Some(hook) = AFTER_FIRST_SWAP.with(|hook| hook.borrow_mut().take()) {
            hook(event_loop, state);
        }
    }

    // Everything is there: put it back where it was.
    let niri = &mut state.niri;
    // Apps that couldn't be carried over stay out of it too.
    niri.replaying.clear();
    niri.restoring_windows.clear();
    niri.layout.restore_workspace_order(&placement.monitors);
    niri.restoring_workspaces.clear();
    if let Some(focused) = placement.focused {
        let window = niri
            .layout
            .windows()
            .find(|(_, mapped)| mapped.id().get() == focused)
            .map(|(_, mapped)| mapped.window.clone());
        if let Some(window) = window {
            niri.layout.activate_window(&window);
        }
    }
    // The engine that ran meanwhile placed the windows as new ones, and stored that on them.
    for saved in &saved_windows {
        niri.layout.restore_engine_data(
            |mapped| mapped.id().get() == saved.id,
            saved.engine.data.clone(),
        );
    }
    if let Some(engine) = placement.engine {
        crate::layout::tiling::engine::reload_with_state(engine);
    }
    replay::catch_up(state, &apps);
    // An app that couldn't be carried over is disconnected with this.
    ARRIVAL.set(None);
    info!("carried {} of {count} apps over", apps.len());
    apps.into_iter().map(|(client, _)| client).collect()
}

/// An app's name for the log, from its process.
fn app_name(credentials: Option<(i32, u32, u32)>) -> String {
    let Some((pid, _, _)) = credentials else {
        return String::from("an app");
    };
    match fs::read_to_string(format!("/proc/{pid}/comm")) {
        Ok(comm) => format!("{} ({pid})", comm.trim()),
        Err(_) => format!("pid {pid}"),
    }
}

/// The process, user and group at the other end of `socket`.
fn peer_credentials(socket: BorrowedFd) -> Option<(i32, u32, u32)> {
    #[cfg(target_os = "linux")]
    {
        let c = smithay::reexports::rustix::net::sockopt::socket_peercred(socket).ok()?;
        Some((c.pid.as_raw_nonzero().get(), c.uid.as_raw(), c.gid.as_raw()))
    }
    // Only a restart asks, which is refused elsewhere.
    #[cfg(not(target_os = "linux"))]
    {
        let _ = socket;
        None
    }
}

/// Takes the apps out of `recorder`'s bento, with their sockets and records, for another bento to
/// carry on with. Apps it can't carry, it leaves behind, to be disconnected. A replay's connection
/// isn't an app.
fn collect_clients(
    recorder: &'static Recorder,
    windows: &mut HashMap<usize, Vec<SavedWindow>>,
) -> Vec<Arriving> {
    let lib = recorder.lib();
    let mut apps = Vec::new();
    for client in recorder.clients() {
        if recorder.is_replay(client) {
            continue;
        }
        // SAFETY: the recorder only lists live clients.
        let fd = unsafe {
            (lib.client_flush)(client);
            (lib.client_get_fd)(client)
        };
        // SAFETY: the client's socket is open while the client lives.
        let socket = unsafe { BorrowedFd::borrow_raw(fd) };
        let Some(info) = recorder.info(client) else {
            continue;
        };
        // An app bento connected through a socket pair, such as a portal on its service channel,
        // has bento's own credentials, which say nothing about the app.
        let credentials = peer_credentials(socket).filter(|_| !info.credentials_unknown);
        let name = app_name(credentials);
        // SAFETY: the recorder only lists live clients.
        let (record, fds) = match unsafe { recorder.export(client) } {
            Ok(export) => export,
            Err(err) => {
                warn!("can't carry {name} over: {err}");
                continue;
            }
        };
        let socket = match fcntl_dupfd_cloexec(socket, 0) {
            Ok(socket) => socket,
            Err(err) => {
                warn!("can't carry {name} over: {err}");
                continue;
            }
        };
        apps.push(Arriving {
            socket,
            fds,
            credentials,
            info,
            record,
            windows: windows.remove(&(client as usize)).unwrap_or_default(),
        });
    }
    apps
}

/// What leaves with a restart besides the session: the apps, the latest serial handed out, which
/// the next bento goes past, and where the windows were.
struct Departing {
    apps: Vec<Arriving>,
    serial: u32,
    placement: Placement,
}

impl State {
    /// Where the windows are, by the app they belong to.
    fn save_placement(&self) -> (Placement, HashMap<usize, Vec<SavedWindow>>) {
        let layout = &self.niri.layout;
        let mut windows: HashMap<usize, Vec<SavedWindow>> = HashMap::new();
        if let Some(lib) = libwayland::lib() {
            for (_, _, ws) in layout.workspaces() {
                for mapped in ws.windows() {
                    let toplevel = mapped.toplevel().xdg_toplevel();
                    let resource = toplevel.id().as_ptr();
                    if resource.is_null() {
                        continue;
                    }
                    // SAFETY: the toplevel is live, so its resource is.
                    let client = unsafe { (lib.resource_get_client)(resource.cast()) };
                    windows
                        .entry(client as usize)
                        .or_default()
                        .push(SavedWindow {
                            toplevel: toplevel.id().protocol_id(),
                            id: mapped.id().get(),
                            engine: ws
                                .tiles()
                                .find(|tile| tile.window().window == mapped.window)
                                .map(|tile| tile.engine_tile())
                                .unwrap_or_default(),
                            workspace: ws.id().get(),
                            floating: ws.is_floating(&mapped.window),
                        });
                }
            }
        }
        let placement = Placement {
            engine: crate::layout::tiling::engine::save_for_restart(),
            monitors: layout.saved_workspaces(),
            focused: layout.focus().map(|mapped| mapped.id().get()),
        };
        (placement, windows)
    }

    /// Takes the apps out of this bento for another to carry on with. They lose the keyboard and
    /// the pointer, which the other gives back.
    fn hand_over_apps(&mut self) -> Departing {
        let (placement, mut windows) = self.save_placement();
        let serial = SERIAL_COUNTER.next_serial();
        if let Some(keyboard) = self.niri.seat.get_keyboard() {
            keyboard.set_focus(self, None, serial);
        }
        if let Some(pointer) = self.niri.seat.get_pointer() {
            let event = MotionEvent {
                location: pointer.current_location(),
                serial,
                time: InputTime::now(),
            };
            pointer.motion(self, None, &event);
            pointer.frame(self);
        }
        self.refresh_and_flush_clients();
        let apps = match self.niri.recorder {
            Some(recorder) => collect_clients(recorder, &mut windows),
            None => Vec::new(),
        };
        Departing {
            apps,
            serial: u32::from(SERIAL_COUNTER.next_serial()),
            placement,
        }
    }
}

#[cfg(test)]
type BeforeSwap = Box<dyn FnOnce(&mut calloop::EventLoop<'static, State>, &mut State)>;

#[cfg(test)]
thread_local! {
    static BEFORE_SWAP: RefCell<Option<BeforeSwap>> = const { RefCell::new(None) };
    static AFTER_FIRST_SWAP: RefCell<Option<BeforeSwap>> = const { RefCell::new(None) };
}

/// Has the next restore run `hook` once the first app's socket took over, before the others'.
#[cfg(test)]
pub fn after_first_swap_for_test(
    hook: impl FnOnce(&mut calloop::EventLoop<'static, State>, &mut State) + 'static,
) {
    AFTER_FIRST_SWAP.with(|after| *after.borrow_mut() = Some(Box::new(hook)));
}

/// Has the next restore run `hook` once the apps are replayed, before their sockets take over.
#[cfg(test)]
pub fn before_swap_for_test(
    hook: impl FnOnce(&mut calloop::EventLoop<'static, State>, &mut State) + 'static,
) {
    BEFORE_SWAP.with(|before| *before.borrow_mut() = Some(Box::new(hook)));
}

/// Apps on their way from one bento to another in the same process, for tests.
#[cfg(test)]
pub struct AppsInTransit(Departing);

#[cfg(test)]
impl AppsInTransit {
    /// Gives every app the process `pid`: in tests, bento and its apps share one.
    pub fn set_pid_for_test(&mut self, pid: i32) {
        for app in &mut self.0.apps {
            app.credentials = Some((pid, 0, 0));
        }
    }

    /// Has them arrive in this bento, as from the previous image.
    pub fn arrive(self) {
        let Departing {
            apps,
            serial,
            placement,
        } = self.0;
        let arrival = Arrival {
            clients: apps.into_iter().map(Rc::new).collect(),
            carried: HashMap::new(),
            wayland_socket: None,
            serial,
            placement,
        };
        set_arrival(arrival, None);
    }

    /// What a panic right now hands back to the previous build, as that build reads it.
    pub fn after_panic() -> Self {
        let memfd = write_handover(&handover_after_panic(None), format::VERSION).unwrap();
        let (handover, _) = read_handover(&memfd).unwrap();
        let clients = handover.clients.into_iter();
        Self(Departing {
            // SAFETY: the handover just recorded these descriptors, and nothing else owns them.
            apps: clients.map(|app| unsafe { from_inherited(app) }).collect(),
            serial: handover.serial,
            placement: handover.placement,
        })
    }
}

#[cfg(test)]
impl State {
    pub fn hand_over_apps_for_test(&mut self) -> AppsInTransit {
        AppsInTransit(self.hand_over_apps())
    }
}

/// Lets go of the keyboard and the pointer, as a restore does before swapping the apps in.
#[cfg(test)]
pub fn forget_focus_for_test(state: &mut State) {
    replay::forget_focus(state);
}

/// Carries apps handed over by another bento in this process into this one, returning how many
/// made it.
#[cfg(test)]
pub fn restore_apps_for_test(
    event_loop: &mut calloop::EventLoop<'static, State>,
    state: &mut State,
    apps: AppsInTransit,
) -> usize {
    state
        .niri
        .layout
        .clash_workspace_ids_for_test(&apps.0.placement.monitors);
    apps.arrive();
    restore(event_loop, state).len()
}

impl Niri {
    /// Sends the toplevel or popup of `surface` a configure, returning its serial.
    fn resend_xdg_configure(&self, surface: &WlSurface) -> Option<Serial> {
        if let Some(toplevel) = self
            .xdg_shell_state
            .toplevel_surfaces()
            .iter()
            .find(|t| t.wl_surface() == surface)
        {
            return Some(toplevel.send_configure());
        }
        match self.popups.find_popup(surface)? {
            PopupKind::Xdg(popup) => popup.send_configure().ok(),
            _ => None,
        }
    }

    /// Sends the layer surface of `surface` a configure, returning its serial.
    pub(super) fn resend_layer_configure(&self, surface: &WlSurface) -> Option<Serial> {
        self.layer_shell_state
            .layer_surfaces()
            .find(|l| l.wl_surface() == surface)
            .map(|l| l.send_configure())
    }

    /// Dismisses the popup of `surface`, which a restart doesn't keep open.
    fn dismiss_popup(&self, surface: &WlSurface) {
        if let Some(PopupKind::Xdg(popup)) = self.popups.find_popup(surface) {
            popup.send_popup_done();
        }
    }
}

/// Whether this image carries on from one that handed over to it, rather than starting the
/// session.
pub fn is_resumed() -> bool {
    RESUMED.load(Ordering::Relaxed)
}

/// The session the previous image handed over, for the TTY backend to carry on with.
pub fn take_session() -> Option<SessionHandover> {
    RECEIVED_SESSION.lock().unwrap().take()
}

/// Records the session this image runs, for handing it back after a panic.
pub fn set_live_session(session: LogindSession) {
    LIVE_SESSION.with(|live| *live.borrow_mut() = Some(session));
}

/// When this image carries on from another, makes a panic on bento's thread hand everything back
/// to the previous build instead of ending the session.
pub fn install_fallback_hook() {
    if PREVIOUS_EXE.lock().unwrap().is_none() {
        return;
    }
    let _ = MAIN_THREAD.set(thread::current().id());
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default(info);
        if MAIN_THREAD.get() == Some(&thread::current().id()) {
            fall_back_after_panic();
        }
    }));
}

impl State {
    /// Restarts bento as `binary`, handing it the session. Refuses, with a warning, what wouldn't
    /// work.
    pub fn restart(&mut self, binary: String) {
        let version = match self.check_restart(Path::new(&binary)) {
            Ok(version) => version,
            Err(err) => {
                warn!("not restarting as {binary}: {err:#}");
                return;
            }
        };
        // Once this action returns, so that whoever asked hears back first.
        self.niri
            .event_loop
            .insert_idle(move |state| state.restart_now(&binary, version));
    }

    /// Checks what can be checked before anything changes, and returns the handover version
    /// `binary` gets.
    fn check_restart(&self, binary: &Path) -> anyhow::Result<u32> {
        // It takes epoll, /proc and pidfds to carry the apps over.
        ensure!(
            cfg!(target_os = "linux"),
            "restarting in place works only on Linux"
        );
        ensure!(binary.is_absolute(), "the path must be absolute");
        ensure!(
            !self.niri.is_locked(),
            "the screen is locked, and the lock wouldn't survive the restart"
        );
        if let Backend::Tty(tty) = &self.backend {
            ensure!(
                tty.seat_session().as_logind().is_some(),
                "the session runs on libseat, and only bento's own logind session can be handed \
                 over"
            );
        }

        let mut command = Command::new(binary);
        command.arg("handover-versions").stdin(Stdio::null());
        let output = run_briefly(command).context("error running it")?;
        // Builds from before conversions, and other programs, fail or print something else.
        let theirs = output
            .status
            .success()
            .then(|| parse_versions(&String::from_utf8_lossy(&output.stdout)))
            .flatten();
        let Some((oldest, newest)) = theirs else {
            bail!("it can't take over from this build: it doesn't say which handovers it reads");
        };
        // The newer build converts, either way.
        let version = format::VERSION.min(newest);
        ensure!(
            version >= oldest.max(format::OLDEST),
            "it can't take over from this build: it reads handover versions {oldest} to \
             {newest}, and this build writes {} to {}",
            format::OLDEST,
            format::VERSION
        );
        Ok(version)
    }

    fn restart_now(&mut self, binary: &str, version: u32) {
        // Take out what the handover carries, the session first: if that fails, nothing has
        // changed yet. Until the new build has read the handover, all of it can go back.
        let session = match &self.backend {
            Backend::Tty(tty) => match tty.seat_session().as_logind().map(|s| s.hand_over()) {
                Some(Ok(session)) => Some(session),
                Some(Err(err)) => {
                    warn!("not restarting as {binary}: error handing over the session: {err}");
                    return;
                }
                None => None,
            },
            _ => None,
        };
        let Departing {
            apps,
            serial,
            placement,
        } = self.hand_over_apps();
        let wayland_socket = self
            .niri
            .socket_name
            .as_ref()
            .map(|name| name.to_string_lossy().into_owned());
        // The X11 display goes along, with its lock files and sockets, and the satellite serving
        // it, which carries on as an app.
        let x11 = crate::utils::xwayland::satellite::hand_over(self);
        let handover = Handover::new(session, apps, wayland_socket, serial, placement, x11);

        let ready = write_handover(&handover, version).and_then(|memfd| {
            check_handover(binary, &memfd)?;
            handover.survive_exec()?;
            Ok(memfd)
        });
        let memfd = match ready {
            Ok(memfd) => memfd,
            Err(err) => {
                warn!("not restarting as {binary}: {err:#}");
                self.take_back(handover);
                return;
            }
        };
        info!("restarting as {binary}, with handover version {version}");

        // Clear what would stand in the new image's way: the IPC socket is named after bento's
        // pid, which the exec keeps, and a second bento-services would fight this one for its
        // names.
        self.niri.ipc_server = None;
        self.niri.hand_over_data_program();
        let this_exe = open(
            "/proc/self/exe",
            OFlags::PATH | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok();

        let err = exec(Target::Path(Path::new(binary)), &memfd, this_exe.as_ref());
        error!("error starting {binary}: {err}");
        // The session is handed over and the IPC is gone: carry on as this build instead, which
        // reads any version it writes.
        if let Some(this_exe) = &this_exe {
            let err = exec(Target::Fd(this_exe), &memfd, None);
            error!("error starting this build again: {err}");
        }
        process::exit(1);
    }

    /// Puts back what `restart_now` took out, for a handover that isn't going to happen.
    fn take_back(&mut self, handover: Handover) {
        if let Some(session) = handover.session {
            // SAFETY: Handover::new recorded these descriptors moments ago, and nothing else owns
            // them.
            let session = unsafe { session.into_handover() };
            let live = match &self.backend {
                Backend::Tty(tty) => tty.seat_session().as_logind(),
                _ => None,
            };
            let taken = match (session, live) {
                (Ok(session), Some(live)) => live.take_back(session).map_err(|e| e.to_string()),
                (Ok(_), None) => Err(String::from("this bento runs no logind session")),
                (Err(err), _) => Err(err.to_string()),
            };
            if let Err(err) = taken {
                error!("error taking the logind session back: {err}");
            }
        }
        // The apps' sockets went as copies, and their connections carry on here.
        for app in handover.clients {
            // SAFETY: as for the session.
            drop(unsafe { from_inherited(app) });
        }
        if let Some(x11) = handover.x11 {
            // SAFETY: as for the session.
            let x11 = unsafe { x11_from_inherited(x11) };
            crate::utils::xwayland::satellite::take_back(self, x11);
        }
        // The apps heard the keyboard and the pointer leave, which bento now tells them again.
        self.niri.keyboard_focus = crate::niri::KeyboardFocus::Layout { surface: None };
        self.niri.pointer_contents = Default::default();
        self.update_keyboard_focus();
        self.refresh_pointer_contents();
        self.refresh_and_flush_clients();
    }
}

/// The handover versions this build reads, as `restart` asks a build: the oldest and the newest.
pub fn versions() -> String {
    format!("{} {}", format::OLDEST, format::VERSION)
}

fn parse_versions(text: &str) -> Option<(u32, u32)> {
    let mut words = text.split_whitespace();
    let oldest = words.next()?.parse().ok()?;
    let newest = words.next()?.parse().ok()?;
    (words.next().is_none() && oldest <= newest).then_some((oldest, newest))
}

/// Reads a handover the way this build would after the exec, without taking any of it, for the
/// build that is about to hand it over.
pub fn check(json: &[u8]) -> anyhow::Result<()> {
    parse_handover(json).map(drop)
}

/// Has `binary` read the handover in `memfd`, the way it will after the exec.
fn check_handover(binary: &str, memfd: &OwnedFd) -> anyhow::Result<()> {
    let mut command = Command::new(binary);
    command
        .arg("handover-check")
        .stdin(Stdio::from(memfd.try_clone()?));
    let output = run_briefly(command).context("error running it to check the handover")?;
    // It read from the offset the descriptors share.
    File::from(memfd.try_clone()?).seek(SeekFrom::Start(0))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let reason = stderr.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("");
        bail!("it can't read this build's handover: {}", reason.trim());
    }
    Ok(())
}

/// Runs `command` to the end, which bento waits for, giving up on it after a while.
fn run_briefly(mut command: Command) -> anyhow::Result<std::process::Output> {
    const TIMEOUT: Duration = Duration::from_secs(10);
    let child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let pid = child.id();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(TIMEOUT) {
        Ok(output) => Ok(output?),
        Err(_) => {
            // SAFETY: only sends a signal.
            unsafe { libc::kill(pid as i32, libc::SIGKILL) };
            bail!("it didn't finish within {} seconds", TIMEOUT.as_secs())
        }
    }
}

enum Target<'a> {
    Path(&'a Path),
    Fd(&'a OwnedFd),
}

/// Starts `target` the way this image started, with the handover in `memfd`. Returns only when
/// that fails.
fn exec(target: Target, memfd: &OwnedFd, previous_exe: Option<&OwnedFd>) -> io::Error {
    let Some(startup) = STARTUP.get() else {
        return io::Error::other("how bento started wasn't recorded");
    };
    // What the next image takes must stay open through the exec.
    for fd in [Some(memfd), previous_exe].into_iter().flatten() {
        if let Err(err) = fcntl_setfd(fd, FdFlags::empty()) {
            return err.into();
        }
    }

    let cstring = |bytes: &[u8]| CString::new(bytes).ok();
    let mut env: Vec<CString> = startup
        .env
        .iter()
        .filter_map(|(name, value)| cstring(&[name.as_bytes(), b"=", value.as_bytes()].concat()))
        .collect();
    env.extend(cstring(
        format!("{FD_VAR}={}", memfd.as_raw_fd()).as_bytes(),
    ));
    if let Some(exe) = previous_exe {
        env.extend(cstring(
            format!("{PREVIOUS_EXE_VAR}={}", exe.as_raw_fd()).as_bytes(),
        ));
    }
    let mut args: Vec<CString> = startup
        .args
        .iter()
        .filter_map(|arg| cstring(arg.as_bytes()))
        .collect();
    let path = match target {
        Target::Path(path) => match cstring(path.as_os_str().as_bytes()) {
            Some(path) => Some(path),
            None => return io::Error::other("the path holds a nul byte"),
        },
        Target::Fd(_) => None,
    };
    if let (Some(path), Some(arg0)) = (&path, args.first_mut()) {
        *arg0 = path.clone();
    }

    let pointers = |strings: &[CString]| -> Vec<*const c_char> {
        strings
            .iter()
            .map(|s| s.as_ptr())
            .chain([std::ptr::null()])
            .collect()
    };
    let argv = pointers(&args);
    let envp = pointers(&env);

    // The next image raises the limit again, and gives its children what it finds.
    restore_nofile_rlimit();
    // SAFETY: argv and envp are null-terminated arrays of nul-terminated strings that outlive the
    // call.
    unsafe {
        match (&target, &path) {
            (Target::Path(_), Some(path)) => {
                libc::execve(path.as_ptr(), argv.as_ptr(), envp.as_ptr())
            }
            (Target::Fd(fd), _) => libc::fexecve(fd.as_raw_fd(), argv.as_ptr(), envp.as_ptr()),
            (Target::Path(_), None) => unreachable!(),
        };
    }
    io::Error::last_os_error()
}

/// Writes `handover` into a memfd, as version `version`.
fn write_handover(handover: &Handover, version: u32) -> anyhow::Result<OwnedFd> {
    let mut json = serde_json::to_value(handover)?;
    format::convert(&mut json, version)?;
    let json = serde_json::to_vec(&json)?;
    let mut file = File::from(memfd_create("bento-handover", MemfdFlags::CLOEXEC)?);
    file.write_all(&json)?;
    file.seek(SeekFrom::Start(0))?;
    Ok(file.into())
}

/// Reads the handover in `memfd`, returning it and the version it came in.
fn read_handover(memfd: &OwnedFd) -> anyhow::Result<(Handover, u32)> {
    let mut file = File::from(memfd.try_clone()?);
    let mut json = Vec::new();
    file.read_to_end(&mut json)?;
    // Back to the start, for handing it on as it is.
    file.seek(SeekFrom::Start(0))?;
    parse_handover(&json)
}

/// Reads a handover of any version this build knows into this build's format, returning it and
/// the version it came in.
fn parse_handover(json: &[u8]) -> anyhow::Result<(Handover, u32)> {
    let mut value: serde_json::Value = serde_json::from_slice(json)?;
    let version = format::version_of(&value)?;
    format::convert(&mut value, format::VERSION)?;
    Ok((serde_json::from_value(value)?, version))
}

/// Takes the descriptor that the environment variable `name` names, and keeps it from children.
fn take_fd_var(name: &str) -> Option<OwnedFd> {
    let value = env::var(name).ok()?;
    env::remove_var(name);
    let Ok(raw) = value.parse::<RawFd>() else {
        warn!("ignoring {name}={value:?}, which isn't a file descriptor");
        return None;
    };
    // SAFETY: only checks whether the descriptor is open.
    if fcntl_getfd(unsafe { BorrowedFd::borrow_raw(raw) }).is_err() {
        warn!("ignoring {name}={raw}, which isn't open");
        return None;
    }
    // SAFETY: the previous image passed it on for this image alone.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let _ = fcntl_setfd(&fd, FdFlags::CLOEXEC);
    Some(fd)
}

/// Hands the session back to the previous build after a panic.
fn fall_back_after_panic() {
    static ONCE: AtomicBool = AtomicBool::new(false);
    if ONCE.swap(true, Ordering::Relaxed) {
        return;
    }
    let Some(exe) = PREVIOUS_EXE.try_lock().ok().and_then(|mut exe| exe.take()) else {
        return;
    };

    // The session as it is now: the one this image runs, or the one it hasn't taken yet.
    let live = LIVE_SESSION
        .try_with(|live| live.try_borrow().ok().and_then(|live| live.clone()))
        .ok()
        .flatten();
    let session = match live {
        Some(live) => match live.hand_over() {
            Ok(session) => Some(session),
            Err(err) => {
                error!("can't hand the session back to the previous bento: {err}");
                return;
            }
        },
        None => RECEIVED_SESSION
            .try_lock()
            .ok()
            .and_then(|mut session| session.take()),
    };

    error!("this build of bento panicked: handing back to the previous one");
    remove_files_named_for_this_image();
    let handover = handover_after_panic(session);
    // In the version this image got, which the previous build reads.
    let version = RECEIVED_VERSION
        .try_lock()
        .map_or(format::VERSION, |version| *version);
    let ready = write_handover(&handover, version).and_then(|memfd| {
        handover.survive_exec()?;
        Ok(memfd)
    });
    match ready {
        Ok(memfd) => {
            let err = exec(Target::Fd(&exe), &memfd, None);
            error!("error handing back to the previous bento: {err}");
        }
        Err(err) => error!("error writing the handover: {err:#}"),
    }
}

/// Gathers what goes back to the previous build after a panic: `session`, and the apps.
///
/// Until the apps have all carried on here, those that haven't go back as they came, and the
/// windows go back where they were.
fn handover_after_panic(session: Option<SessionHandover>) -> Handover {
    let mut arrival = ARRIVAL
        .try_with(|arrival| arrival.try_borrow_mut().ok()?.take())
        .ok()
        .flatten();
    let recorder = LIVE_RECORDER.try_with(Cell::get).ok().flatten();
    let mut windows = arrival
        .as_mut()
        .map(|arrival| std::mem::take(&mut arrival.carried))
        .unwrap_or_default();
    let mut clients = recorder
        .map(|recorder| collect_clients(recorder, &mut windows))
        .unwrap_or_default();
    let mut serial = u32::from(SERIAL_COUNTER.next_serial());
    let (wayland_socket, placement) = match arrival {
        Some(arrival) => {
            clients.extend(arrival.clients.into_iter().filter_map(give_back));
            // This image's serials go past the previous one's only as it restores the apps.
            if arrival.serial.wrapping_sub(serial) as i32 > 0 {
                serial = arrival.serial;
            }
            (arrival.wayland_socket, arrival.placement)
        }
        // bento's state may be mid-change: the apps go back, but not where their windows were.
        None => (env::var("WAYLAND_DISPLAY").ok(), Placement::default()),
    };
    let x11 = RECEIVED_X11
        .try_with(|x11| x11.try_borrow_mut().ok()?.take())
        .ok()
        .flatten();
    Handover::new(session, clients, wayland_socket, serial, placement, x11)
}

/// Takes back an app that hasn't carried on here. Its replay may be using it: then this is a copy.
fn give_back(app: Rc<Arriving>) -> Option<Arriving> {
    // Copies only when it has to: before bento raises its limit on descriptors, there may not be
    // room for them.
    match Rc::try_unwrap(app) {
        Ok(app) => Some(app),
        Err(app) => match app.try_clone() {
            Ok(app) => Some(app),
            Err(err) => {
                error!("can't hand {} back: {err}", app_name(app.credentials));
                None
            }
        },
    }
}

/// Removes the IPC socket and the X11 lock files this image made, which would stand in the next
/// image's way. A planned restart drops their owners instead; after a panic, the lock files are
/// found from the environment, and checked to be this image's own.
fn remove_files_named_for_this_image() {
    let pid = process::id();
    let ipc_socket = LIVE_IPC_SOCKET
        .try_with(|path| path.try_borrow_mut().ok()?.take())
        .ok()
        .flatten();
    if let Some(path) = ipc_socket {
        let _ = fs::remove_file(path);
    }
    if let Some(display) = env::var("DISPLAY").ok().and_then(|d| {
        d.strip_prefix(':')
            .filter(|n| n.bytes().all(|b| b.is_ascii_digit()))
            .map(str::to_owned)
    }) {
        let lock = format!("/tmp/.X{display}-lock");
        let ours = fs::read_to_string(&lock).is_ok_and(|text| text.trim() == pid.to_string());
        if ours {
            let _ = fs::remove_file(format!("/tmp/.X11-unix/X{display}"));
            let _ = fs::remove_file(lock);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    /// The same handover in every version this build knows, oldest first.
    const SAMPLES: &[(u32, &str)] = &[
        (2, include_str!("samples/v2.json")),
        (3, include_str!("samples/v3.json")),
        (4, include_str!("samples/v4.json")),
    ];

    fn sample(version: u32) -> Value {
        let (_, json) = SAMPLES.iter().find(|(v, _)| *v == version).unwrap();
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn every_version_has_a_sample() {
        let versions: Vec<u32> = SAMPLES.iter().map(|(version, _)| *version).collect();
        let known: Vec<u32> = (format::OLDEST..=format::VERSION).collect();
        assert_eq!(versions, known);
        for &(version, _) in SAMPLES {
            assert_eq!(format::version_of(&sample(version)).unwrap(), version);
        }
    }

    #[test]
    fn the_newest_sample_is_what_this_build_writes() {
        let sample = sample(format::VERSION);
        let handover: Handover = serde_json::from_value(sample.clone()).unwrap_or_else(|err| {
            panic!(
                "this build can't read the newest sample ({err}): when the handover format \
                 changes, bump format::VERSION, and add a migration and a sample for the new \
                 version"
            )
        });
        assert_eq!(
            serde_json::to_value(&handover).unwrap(),
            sample,
            "this build doesn't write the newest sample as it is: when the handover format \
             changes, bump format::VERSION, and add a migration and a sample for the new version"
        );
    }

    #[test]
    fn every_sample_converts_into_every_other() {
        for &(from, _) in SAMPLES {
            for &(to, _) in SAMPLES {
                let mut handover = sample(from);
                format::convert(&mut handover, to).unwrap();
                assert_eq!(handover, sample(to), "converting version {from} to {to}");
            }
        }
    }

    #[test]
    fn every_sample_reads() {
        for &(version, json) in SAMPLES {
            let (_, read) = parse_handover(json.as_bytes()).unwrap();
            assert_eq!(read, version);
        }
    }

    #[test]
    fn handover_round_trip() {
        let handover = Handover::new(None, Vec::new(), None, 0, Placement::default(), None);
        let memfd = write_handover(&handover, format::VERSION).unwrap();
        let (read, version) = read_handover(&memfd).unwrap();
        assert_eq!(version, format::VERSION);
        assert!(read.session.is_none());
        // Reading leaves it as it was, for handing it on.
        assert_eq!(read_handover(&memfd).unwrap().1, format::VERSION);
    }

    /// A build that panics before it took anything in hands back all it got: the apps, and what
    /// came with them.
    #[test]
    fn an_early_panic_hands_everything_back() {
        let null = || OwnedFd::from(File::open("/dev/null").unwrap());
        let mut arriving = sample(format::VERSION);
        arriving["session"] = Value::Null;
        let handover: Handover = serde_json::from_value(arriving.clone()).unwrap();
        // The sample's descriptors are made up.
        let clients: Vec<Rc<Arriving>> = handover
            .clients
            .into_iter()
            .map(|app| {
                Rc::new(Arriving {
                    socket: null(),
                    fds: app.fds.iter().map(|_| null()).collect(),
                    credentials: app.credentials,
                    info: app.info,
                    record: app.record,
                    windows: app.windows,
                })
            })
            .collect();
        let x11 = handover.x11.map(|x11| SatelliteHandover {
            x11: X11Parts {
                display_name: x11.display_name,
                abstract_fd: x11.abstract_fd.map(|_| null()),
                unix_fd: null(),
                unix_path: x11.unix_path,
                lock_path: x11.lock_path,
            },
            running: x11.running,
        });
        assert!(!clients.is_empty() && x11.is_some());
        set_arrival(
            Arrival {
                clients,
                carried: HashMap::new(),
                wayland_socket: handover.wayland_socket,
                serial: handover.serial,
                placement: handover.placement,
            },
            x11,
        );

        let mut back = serde_json::to_value(handover_after_panic(None)).unwrap();
        // All but the descriptors' numbers, which are this process's.
        for handover in [&mut arriving, &mut back] {
            for app in handover["clients"].as_array_mut().unwrap() {
                app["socket"].take();
                app["fds"] = app["fds"].as_array().unwrap().len().into();
            }
            if !handover["x11"].is_null() {
                handover["x11"]["unix_fd"].take();
                handover["x11"]["abstract_fd"].take();
            }
        }
        assert_eq!(back, arriving);
    }

    /// The IPC socket is named after bento's pid, which the previous build has too, so one left
    /// behind would keep that build from making its own.
    #[test]
    fn a_panic_leaves_no_ipc_socket_behind() {
        let event_loop = calloop::EventLoop::<State>::try_new().unwrap();
        let name = std::ffi::OsStr::new("handover-test");
        let server = crate::ipc::server::IpcServer::start(&event_loop.handle(), Some(name));
        let server = server.unwrap();
        let path = server.socket_path.clone().unwrap();
        assert!(path.exists());

        remove_files_named_for_this_image();
        assert!(!path.exists());
    }

    #[test]
    fn refuses_versions_it_doesnt_know() {
        for version in [format::OLDEST - 1, format::VERSION + 1] {
            let mut handover = sample(format::VERSION);
            handover["version"] = version.into();
            assert!(check(&serde_json::to_vec(&handover).unwrap()).is_err());
        }
    }

    #[test]
    fn refuses_fields_it_doesnt_know() {
        // Like a handover from a build on another branch, which changed the format under the same
        // version.
        let mut handover = sample(format::VERSION);
        handover["placement"]["monitors"][0]["extra"] = true.into();
        assert!(check(&serde_json::to_vec(&handover).unwrap()).is_err());
    }

    #[test]
    fn reads_what_a_build_says_it_reads() {
        assert_eq!(
            parse_versions(&versions()),
            Some((format::OLDEST, format::VERSION))
        );
        assert_eq!(parse_versions("2"), None);
        assert_eq!(parse_versions("3 2"), None);
        assert_eq!(parse_versions("2 3 4"), None);
    }
}
