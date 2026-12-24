//! Carries apps over into a new bento.
//!
//! Each app's record is replayed into a throwaway connection, as if the app sent it all again,
//! with bento handling it as usual. bento's answers go nowhere: the app already had them from the
//! old bento. Then the app's own socket takes the throwaway connection's place under libwayland,
//! and the app carries on talking to bento directly, none the wiser.
//!
//! A few things can't be replayed as they were. Global numbers differ between bentos, so binds
//! are translated by interface, and monitors by name. A window's first configure has to happen
//! again before its buffer, so the replay commits it bare first and acknowledges the configure
//! itself. Configures the app hasn't acknowledged yet are sent again under the same serials, so
//! that its late acknowledgement is still valid. Objects bento made for the app, like clipboard
//! offers, get stand-ins that keep their ids valid, and are announced gone.

use std::collections::HashMap;
use std::ffi::{c_int, c_void, CString};
use std::fs;
use std::io::{self, IoSlice, Read};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::time::{Duration, Instant};

use calloop::generic::Generic;
use calloop::{EventLoop, Interest, Mode, PostAction, RegistrationToken};
use smithay::reexports::rustix;
use smithay::reexports::rustix::net::{
    sendmsg, SendAncillaryBuffer, SendAncillaryMessage, SendFlags,
};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Client;
use smithay::utils::SERIAL_COUNTER;

use super::libwayland::{
    self, str_from, wl_argument, wl_interface, wl_message, Lib, SERVER_ID_START,
};
use super::recorder::{ClientInfo, InterfaceDesc, Record, Recorder, Selection};
use super::wire::{self, Arg, Header};
use crate::niri::{NewClient, State};

/// How long the replay waits for bento to configure a window.
const CONFIGURE_TIMEOUT: Duration = Duration::from_secs(2);

/// An app on its way into this bento.
pub struct Arriving {
    pub socket: OwnedFd,
    pub fds: Vec<OwnedFd>,
    pub credentials: Option<(i32, u32, u32)>,
    pub info: ClientInfo,
    pub record: Record,
    /// Where its windows were.
    pub windows: Vec<super::SavedWindow>,
}

impl Arriving {
    /// A copy, whose descriptors are the same open files.
    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            socket: self.socket.try_clone()?,
            fds: self
                .fds
                .iter()
                .map(OwnedFd::try_clone)
                .collect::<io::Result<_>>()?,
            credentials: self.credentials,
            info: self.info.clone(),
            record: self.record.clone(),
            windows: self.windows.clone(),
        })
    }
}

/// An app whose record was replayed, waiting for its socket to take over.
pub struct Replayed {
    /// The app's name, for the log.
    name: String,
    feed: UnixStream,
    /// The app as it arrived, with its socket.
    arriving: Rc<Arriving>,
    client: Client,
    wl_client: *mut libwayland::Client,
    /// Stand-ins, with the interfaces they were made with.
    stand_ins: Vec<(*mut libwayland::Resource, &'static InterfaceDesc)>,
    /// Configures to send again: the surface's role, and its serials.
    pending: Vec<(Role, u32)>,
    /// Popups, which the restart dismisses.
    popups: Vec<u32>,
    /// The windows and panels, which get a configure of their own once the app hears again.
    roles: Vec<Role>,
    /// Reads what bento sends the replay until the app's socket takes over.
    drain: RegistrationToken,
    /// Selections the app owned that it couldn't claim again, by their sources, which hear
    /// they're cancelled once the app hears again: until then, the app pastes from them.
    unclaimed: Vec<(Selection, u32)>,
}

#[derive(Clone, Copy, Debug)]
pub enum Role {
    /// An `xdg_surface`, and its `wl_surface`.
    Xdg(u32, u32),
    /// A `zwlr_layer_surface_v1`, and its `wl_surface`.
    Layer(u32, u32),
}

struct Replay<'a> {
    event_loop: &'a mut EventLoop<'static, State>,
    state: &'a mut State,
    feed: UnixStream,
    client: Client,
    inbox: Vec<u8>,
    /// The interface of each object the replay made.
    interfaces: HashMap<u32, String>,
    /// The globals this bento announced, as name and interface.
    globals: Vec<(u32, String)>,
    /// The next id libwayland expects the app to make.
    next_id: u32,
    /// The `wl_surface` of each `xdg_surface`.
    xdg_surfaces: HashMap<u32, u32>,
    /// Surfaces whose role waits for its first configure.
    unconfigured: HashMap<u32, Role>,
    /// The latest configure serial on each role object.
    configured: HashMap<u32, u32>,
    roles: Vec<Role>,
    popups: Vec<u32>,
    /// The monitor each bound `wl_output` names.
    output_names: HashMap<u32, String>,
    /// The callback of the sync that ends the replay, and whether bento answered it.
    marker: Option<u32>,
    marker_answered: bool,
}

fn err(what: impl std::fmt::Display) -> String {
    what.to_string()
}

impl Replay<'_> {
    /// Lets bento handle what was sent, and reads what it answered.
    fn pump(&mut self, timeout: Duration) -> Result<(), String> {
        self.event_loop
            .dispatch(Some(timeout), self.state)
            .map_err(err)?;
        self.state.refresh_and_flush_clients();
        self.read_events()
    }

    fn read_events(&mut self) -> Result<(), String> {
        let mut buf = [0u8; 16 * 1024];
        loop {
            // Descriptors bento sends, like keymaps, are closed with what's read.
            match self.feed.read(&mut buf) {
                Ok(0) => return Err(String::from("bento closed the connection")),
                Ok(n) => self.inbox.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => (),
                Err(e) => return Err(err(e)),
            }
        }
        while let Some(header) = Header::read(&self.inbox) {
            if header.size < 8 || self.inbox.len() < header.size {
                break;
            }
            let message: Vec<u8> = self.inbox.drain(..header.size).collect();
            self.event(header, &message)?;
        }
        Ok(())
    }

    fn event(&mut self, header: Header, message: &[u8]) -> Result<(), String> {
        if self.marker == Some(header.object) && header.opcode == 0 {
            self.marker_answered = true;
            return Ok(());
        }
        if header.object == 1 && header.opcode == 0 {
            let args = wire::parse("ous", message).unwrap_or_default();
            let object = args.first().and_then(Arg::uint).unwrap_or(0);
            let text = args.get(2).and_then(|a| a.str().map(str::to_owned));
            let interface = self.interfaces.get(&object).cloned().unwrap_or_default();
            return Err(format!(
                "bento refused it: {} (on {interface} {object})",
                text.unwrap_or_default()
            ));
        }
        match (
            self.interfaces.get(&header.object).map(String::as_str),
            header.opcode,
        ) {
            (Some("wl_registry"), 0) => {
                let args = wire::parse("usu", message).unwrap_or_default();
                if let (Some(name), Some(interface)) = (
                    args.first().and_then(Arg::uint),
                    args.get(1).and_then(Arg::str),
                ) {
                    self.globals.push((name, interface.to_owned()));
                }
            }
            (Some("wl_output"), 4) => {
                if let Some(name) = wire::parse("s", message)
                    .and_then(|args| args.first().and_then(|a| a.str().map(str::to_owned)))
                {
                    self.output_names.insert(header.object, name);
                }
            }
            (Some("xdg_surface" | "zwlr_layer_surface_v1"), 0) => {
                if let Some(serial) =
                    wire::parse("u", message).and_then(|args| args.first().and_then(Arg::uint))
                {
                    self.configured.insert(header.object, serial);
                }
            }
            _ => (),
        }
        Ok(())
    }

    /// Sends a message as the app, with its descriptors.
    fn send(&mut self, message: &[u8], fds: &[OwnedFd]) -> Result<(), String> {
        let deadline = Instant::now() + CONFIGURE_TIMEOUT;
        let mut sent = 0;
        while sent < message.len() {
            let result = if sent == 0 && !fds.is_empty() {
                let borrowed: Vec<BorrowedFd> = fds.iter().map(AsFd::as_fd).collect();
                let mut space =
                    vec![MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(borrowed.len()))];
                let mut control = SendAncillaryBuffer::new(&mut space);
                control.push(SendAncillaryMessage::ScmRights(&borrowed));
                sendmsg(
                    &self.feed,
                    &[IoSlice::new(message)],
                    &mut control,
                    SendFlags::DONTWAIT | SendFlags::NOSIGNAL,
                )
            } else {
                rustix::net::send(
                    &self.feed,
                    &message[sent..],
                    SendFlags::DONTWAIT | SendFlags::NOSIGNAL,
                )
            };
            match result {
                Ok(n) => sent += n,
                Err(rustix::io::Errno::AGAIN) => {
                    // bento's side is full: let it read.
                    if Instant::now() > deadline {
                        return Err(String::from("bento stopped reading"));
                    }
                    self.pump(Duration::from_millis(1))?;
                }
                Err(rustix::io::Errno::INTR) => (),
                Err(e) => return Err(err(e)),
            }
        }
        Ok(())
    }

    /// Makes sure libwayland takes `id` as the app's next new object: ids come in order, so the
    /// ids of objects that are long gone are taken by placeholders that end right away.
    fn make_room(&mut self, id: u32) -> Result<(), String> {
        if id >= SERVER_ID_START {
            return Err(format!("the app made an object with bento's id {id}"));
        }
        while self.next_id < id {
            // wl_display.sync makes a callback, which bento ends right away.
            let filler = wire::message(1, 0, &[Arg::NewId(self.next_id)]);
            self.send(&filler, &[])?;
            self.next_id += 1;
        }
        self.next_id = self.next_id.max(id + 1);
        Ok(())
    }

    /// Has the app claim again the selections it owned, as `record` names them, returning those
    /// it couldn't. bento takes a selection only from the app that has the keyboard, so one of
    /// its surfaces has it for the moment.
    fn claim_selections(
        &mut self,
        lib: &Lib,
        recorder: &Recorder,
        wl_client: *mut libwayland::Client,
        selections: &[(String, u32)],
    ) -> Vec<(Selection, u32)> {
        let selections: Vec<(Selection, u32)> = selections
            .iter()
            .filter_map(|(name, source)| Some((Selection::by_name(name)?, *source)))
            .collect();
        if selections.is_empty() {
            return Vec::new();
        }
        // SAFETY: the client is live, and interface names live as long as bento.
        let alive = |id: u32, interface: &str| unsafe {
            let resource = (lib.client_get_object)(wl_client, id);
            !resource.is_null() && str_from((lib.resource_get_class)(resource)) == interface
        };

        let dh = self.state.niri.display_handle.clone();
        let roles = self.roles.iter().map(|role| match *role {
            Role::Xdg(_, surface) | Role::Layer(_, surface) => surface,
        });
        let surfaces = self
            .interfaces
            .iter()
            .filter(|(_, interface)| *interface == "wl_surface")
            .map(|(id, _)| *id);
        let surface = roles.chain(surfaces).find_map(|id| {
            self.client
                .object_from_protocol_id::<WlSurface>(&dh, id)
                .ok()
        });
        if let (Some(surface), Some(keyboard)) = (surface, self.state.niri.seat.get_keyboard()) {
            keyboard.set_focus(self.state, Some(surface), SERIAL_COUNTER.next_serial());
        }

        let mut unclaimed = Vec::new();
        for (selection, source) in selections {
            let (device_interface, source_interface) = selection.interfaces();
            let device = self
                .interfaces
                .iter()
                .find(|(id, interface)| {
                    *interface == device_interface && alive(**id, device_interface)
                })
                .map(|(id, _)| *id);
            let claimed = match device {
                Some(device) if alive(source, source_interface) => {
                    // set_selection(source, serial), whose serial bento doesn't check.
                    let opcode = match selection {
                        Selection::Clipboard => 1,
                        Selection::Primary => 0,
                    };
                    let request =
                        wire::message(device, opcode, &[Arg::Object(source), Arg::Uint(0)]);
                    self.send(&request, &[]).is_ok()
                        && self.pump(Duration::ZERO).is_ok()
                        && recorder.owns(wl_client, selection, source)
                }
                _ => false,
            };
            if !claimed {
                unclaimed.push((selection, source));
            }
        }
        unclaimed
    }

    /// Ends the replay with every id below `next_id` free or taken, and waits until bento has
    /// handled every request. It reads only so much at a time, and what it hasn't read when the
    /// app's socket takes over would be lost, or cut in two. bento answers a sync only after the
    /// requests before it, and the sync's callback takes `next_id`, after placeholders for the
    /// ids before it.
    fn finish(&mut self, next_id: u32) -> Result<(), String> {
        let marker = next_id.max(self.next_id);
        self.make_room(marker)?;
        self.marker = Some(marker);
        self.send(&wire::message(1, 0, &[Arg::NewId(marker)]), &[])?;
        let deadline = Instant::now() + CONFIGURE_TIMEOUT;
        while !self.marker_answered {
            if Instant::now() > deadline {
                return Err(String::from("bento didn't get to the end of the replay"));
            }
            self.pump(Duration::from_millis(1))?;
        }
        Ok(())
    }

    /// Commits a role's surface bare, and acknowledges the configure bento answers with, as the
    /// app did when it made the window.
    fn first_configure(&mut self, role: Role) -> Result<(), String> {
        let (object, surface, ack_opcode) = match role {
            Role::Xdg(xdg, surface) => (xdg, surface, 4),
            Role::Layer(layer, surface) => (layer, surface, 6),
        };
        self.configured.remove(&object);
        self.send(&wire::message(surface, 6, &[]), &[])?;
        let deadline = Instant::now() + CONFIGURE_TIMEOUT;
        loop {
            self.pump(Duration::from_millis(5))?;
            if let Some(serial) = self.configured.remove(&object) {
                return self.send(
                    &wire::message(object, ack_opcode, &[Arg::Uint(serial)]),
                    &[],
                );
            }
            if Instant::now() > deadline {
                return Err(format!("bento didn't configure surface {surface}"));
            }
        }
    }

    /// This bento's name for the old bento's global `name` of `interface`. Monitors go by
    /// their names, which `new_outputs` maps to this bento's globals.
    fn global(
        &self,
        name: u32,
        interface: &str,
        old_outputs: &[(u32, String)],
        new_outputs: &HashMap<String, u32>,
    ) -> Option<u32> {
        if interface == "wl_output" {
            let monitor = old_outputs.iter().find(|(n, _)| *n == name).map(|(_, m)| m);
            if let Some(global) = monitor.and_then(|m| new_outputs.get(m)) {
                return Some(*global);
            }
        }
        self.globals
            .iter()
            .find(|(_, i)| i == interface)
            .map(|(n, _)| *n)
    }
}

/// Replays an app's record into this bento, up to the point where its socket can take over.
pub fn replay(
    event_loop: &mut EventLoop<'static, State>,
    state: &mut State,
    arriving: Rc<Arriving>,
    new_outputs: &HashMap<String, u32>,
) -> Result<Replayed, String> {
    let lib = libwayland::lib().ok_or("libwayland-server can't be reached")?;
    let recorder = state
        .niri
        .recorder
        .ok_or("this bento doesn't record its apps")?;
    let Arriving {
        socket: _,
        fds,
        credentials,
        info,
        record,
        windows,
    } = &*arriving;
    let outputs = record.outputs.clone();

    let (feed, theirs) = UnixStream::pair().map_err(err)?;
    feed.set_nonblocking(true).map_err(err)?;
    let raw = theirs.as_raw_fd();
    let client = state
        .niri
        .insert_client(NewClient {
            client: theirs,
            restricted: info.restricted,
            credentials_unknown: info.credentials_unknown,
            app_id: info.app_id.clone(),
        })
        .ok_or("bento didn't take the connection")?;
    state.niri.replaying.insert(client.id());
    // From the start: windows take their app's process when they appear, during the replay.
    // libwayland knows only the replay's connection, whose other end is bento.
    if let Some(credentials) = *credentials {
        super::set_credentials(client.id(), credentials);
    }
    let wl_client = recorder
        .client_with_fd(raw)
        .ok_or("libwayland lost the connection")?;
    recorder.hold_announcements(wl_client);

    let stand_ins = make_stand_ins(lib, recorder, wl_client, record)?;

    let mut replay = Replay {
        event_loop,
        state,
        feed,
        client,
        inbox: Vec::new(),
        interfaces: HashMap::from([(1, String::from("wl_display"))]),
        globals: Vec::new(),
        next_id: 2,
        xdg_surfaces: HashMap::new(),
        unconfigured: HashMap::new(),
        configured: HashMap::new(),
        roles: Vec::new(),
        popups: Vec::new(),
        output_names: HashMap::new(),
        marker: None,
        marker_answered: false,
    };
    let stream = decode_hex(&record.stream)?;
    let mut fds = fds.as_slice();
    let mut offset = 0;
    for (index, request) in record.requests.iter().enumerate() {
        let len = request.len as usize;
        let mut message = stream
            .get(offset..offset + len)
            .ok_or("the record ends early")?
            .to_vec();
        offset += len;
        let (request_fds, rest) = fds.split_at(fds.len().min(request.fds as usize));
        fds = rest;

        for &(id, _) in &request.creates {
            replay.make_room(id)?;
        }

        let args = wire::parse(&request.signature, &message).unwrap_or_default();
        match (request.interface.as_str(), request.name.as_str()) {
            ("wl_registry", "bind") => {
                // Globals come with the registry, so wait for them once.
                if replay.globals.is_empty() {
                    replay.pump(Duration::ZERO)?;
                }
                let old = args.first().and_then(Arg::uint).unwrap_or(0);
                let interface = args.get(1).and_then(Arg::str).unwrap_or("");
                let new = replay
                    .global(old, interface, &outputs, new_outputs)
                    .ok_or_else(|| {
                        format!("this bento has no {interface} like the old one's global {old}")
                    })?;
                wire::set_first_word(&mut message, new);
            }
            ("xdg_wm_base", "get_xdg_surface") => {
                if let (Some(xdg), Some(surface)) = (
                    args.first().and_then(Arg::uint),
                    args.get(1).and_then(Arg::uint),
                ) {
                    replay.xdg_surfaces.insert(xdg, surface);
                }
            }
            ("wl_surface", "attach" | "commit") => {
                if let Some(role) = replay.unconfigured.remove(&request.target) {
                    replay.first_configure(role)?;
                }
            }
            _ => (),
        }

        for _ in 0..request.times.max(1) {
            replay.send(&message, request_fds)?;
        }
        for (id, interface) in &request.creates {
            replay.interfaces.insert(*id, interface.clone());
        }

        match (request.interface.as_str(), request.name.as_str()) {
            ("xdg_surface", "get_toplevel" | "get_popup") => {
                let xdg = request.target;
                if let Some(&surface) = replay.xdg_surfaces.get(&xdg) {
                    // The window opens where it was.
                    let toplevel = request.creates.first().map(|(id, _)| *id);
                    let saved = windows.iter().find(|w| Some(w.toplevel) == toplevel);
                    if let Some(saved) = saved {
                        // bento has to have made the surface to find it.
                        replay.pump(Duration::ZERO)?;
                        let dh = replay.state.niri.display_handle.clone();
                        if let Ok(surface) = replay
                            .client
                            .object_from_protocol_id::<WlSurface>(&dh, surface)
                        {
                            replay
                                .state
                                .niri
                                .restoring_windows
                                .insert(surface, saved.clone());
                        }
                    }
                    let role = Role::Xdg(xdg, surface);
                    replay.unconfigured.insert(surface, role);
                    replay.roles.push(role);
                    if request.name == "get_popup" {
                        replay.popups.push(surface);
                    }
                }
            }
            ("zwlr_layer_shell_v1", "get_layer_surface") => {
                if let (Some(layer), Some(surface)) = (
                    args.first().and_then(Arg::uint),
                    args.get(1).and_then(Arg::uint),
                ) {
                    let role = Role::Layer(layer, surface);
                    replay.unconfigured.insert(surface, role);
                    replay.roles.push(role);
                }
            }
            _ => (),
        }

        // Keep bento reading, now and then.
        if index % 64 == 63 {
            replay.pump(Duration::ZERO)?;
        }
    }
    let unclaimed = replay.claim_selections(lib, recorder, wl_client, &record.selections);
    // The app may give a new object any id it ever used that's free again, not only the next one
    // after its live objects: libwayland takes only ids within the ones it has seen.
    replay.finish(record.next_id)?;

    let pending = record
        .pending_configures
        .iter()
        .flat_map(|(object, serials)| {
            let role = replay.roles.iter().copied().find(|role| match role {
                Role::Xdg(xdg, _) => xdg == object,
                Role::Layer(layer, _) => layer == object,
            });
            serials
                .iter()
                .filter_map(move |&serial| Some((role?, serial)))
        })
        .collect();

    let drain = drain_until_swap(replay.state, &replay.feed)?;
    Ok(Replayed {
        name: super::app_name(*credentials),
        drain,
        unclaimed,
        feed: replay.feed,
        arriving,
        client: replay.client,
        wl_client,
        stand_ins,
        pending,
        popups: replay.popups,
        roles: replay.roles,
    })
}

/// The global of each of this bento's monitors, by the monitor's name, found by binding them all
/// on a connection of its own, the way an app learns their names.
pub fn probe_outputs(
    event_loop: &mut EventLoop<'static, State>,
    state: &mut State,
) -> HashMap<String, u32> {
    let mut probe = || -> Result<HashMap<String, u32>, String> {
        let (feed, theirs) = UnixStream::pair().map_err(err)?;
        feed.set_nonblocking(true).map_err(err)?;
        let client = state
            .niri
            .insert_client(NewClient {
                client: theirs,
                restricted: false,
                credentials_unknown: false,
                app_id: None,
            })
            .ok_or("bento didn't take the connection")?;
        let mut replay = Replay {
            event_loop: &mut *event_loop,
            state: &mut *state,
            feed,
            client,
            inbox: Vec::new(),
            interfaces: HashMap::from([
                (1, String::from("wl_display")),
                (2, String::from("wl_registry")),
            ]),
            globals: Vec::new(),
            next_id: 3,
            xdg_surfaces: HashMap::new(),
            unconfigured: HashMap::new(),
            configured: HashMap::new(),
            roles: Vec::new(),
            popups: Vec::new(),
            output_names: HashMap::new(),
            marker: None,
            marker_answered: false,
        };
        // wl_display.get_registry.
        replay.send(&wire::message(1, 1, &[Arg::NewId(2)]), &[])?;
        replay.pump(Duration::ZERO)?;
        let outputs: Vec<u32> = replay
            .globals
            .iter()
            .filter(|(_, i)| i == "wl_output")
            .map(|(n, _)| *n)
            .collect();
        let mut by_object = HashMap::new();
        for global in outputs {
            let id = replay.next_id;
            replay.next_id += 1;
            replay.interfaces.insert(id, String::from("wl_output"));
            by_object.insert(id, global);
            // wl_registry.bind, at version 4, the first that names the monitor.
            let bind = wire::message(
                2,
                0,
                &[
                    Arg::Uint(global),
                    Arg::Str(Some(String::from("wl_output"))),
                    Arg::Uint(4),
                    Arg::NewId(id),
                ],
            );
            replay.send(&bind, &[])?;
        }
        replay.pump(Duration::ZERO)?;
        Ok(replay
            .output_names
            .iter()
            .filter_map(|(object, name)| Some((name.clone(), *by_object.get(object)?)))
            .collect())
    };
    match probe() {
        Ok(outputs) => outputs,
        Err(err) => {
            warn!("error finding this bento's monitor globals: {err}");
            HashMap::new()
        }
    }
}

fn decode_hex(hex: &str) -> Result<Vec<u8>, String> {
    let bytes = hex.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return Err(String::from("the record's stream is cut short"));
    }
    bytes
        .chunks(2)
        .map(|pair| {
            std::str::from_utf8(pair)
                .ok()
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
                .ok_or_else(|| String::from("the record's stream isn't hex"))
        })
        .collect()
}

/// An interface rebuilt from its description, for libwayland, kept for good.
fn interface(desc: &InterfaceDesc) -> *const wl_interface {
    let leak = |s: &str| CString::new(s).unwrap_or_default().into_raw().cast_const();
    let messages = |list: &[(String, String)]| -> *const wl_message {
        let messages: Vec<wl_message> = list
            .iter()
            .map(|(name, signature)| {
                let count = wire::types(signature).count();
                // Nothing replays through a stand-in, so the types of its objects don't matter.
                let types = vec![std::ptr::null::<wl_interface>(); count.max(1)];
                wl_message {
                    name: leak(name),
                    signature: leak(signature),
                    types: Box::leak(types.into_boxed_slice()).as_ptr(),
                }
            })
            .collect();
        Box::leak(messages.into_boxed_slice()).as_ptr()
    };
    Box::leak(Box::new(wl_interface {
        name: leak(&desc.name),
        version: desc.version as c_int,
        method_count: desc.requests.len() as c_int,
        methods: messages(&desc.requests),
        event_count: desc.events.len() as c_int,
        events: messages(&desc.events),
    }))
}

/// Requests on a stand-in do nothing, but its destructor destroys it.
unsafe extern "C" fn stand_in_request(
    _user_data: *const c_void,
    target: *mut c_void,
    _opcode: u32,
    message: *const wl_message,
    args: *mut wl_argument,
) -> c_int {
    // SAFETY: libwayland passes the message and its arguments for the call.
    unsafe {
        let message = &*message;
        let signature = str_from(message.signature);
        for (i, ty) in wire::types(signature).enumerate() {
            if ty == wire::Type::Fd {
                libc::close((*args.add(i)).h);
            }
        }
        if matches!(str_from(message.name), "destroy" | "release") {
            if let Some(lib) = libwayland::lib() {
                (lib.resource_destroy)(target);
            }
        }
    }
    0
}

fn make_stand_ins(
    lib: &'static Lib,
    recorder: &'static super::recorder::Recorder,
    client: *mut libwayland::Client,
    record: &Record,
) -> Result<Vec<(*mut libwayland::Resource, &'static InterfaceDesc)>, String> {
    struct Filler(wl_interface);
    // SAFETY: it's immutable, and only points at a static string.
    unsafe impl Sync for Filler {}
    static FILLER: Filler = Filler(wl_interface {
        name: c"bento_handover_filler".as_ptr(),
        version: 1,
        method_count: 0,
        methods: std::ptr::null(),
        event_count: 0,
        events: std::ptr::null(),
    });
    let mut stand_ins = Vec::new();
    let mut fillers = Vec::new();
    let mut next = SERVER_ID_START;
    // SAFETY: the client is live, and libwayland gives its objects the ids asked for, in order.
    unsafe {
        for stand_in in &record.stand_ins {
            while next < stand_in.id {
                let filler = (lib.resource_create)(client, &FILLER.0, 1, 0);
                if filler.is_null() || (lib.resource_get_id)(filler) != next {
                    return Err(String::from(
                        "libwayland gave a placeholder an unexpected id",
                    ));
                }
                fillers.push(filler);
                next += 1;
            }
            let interface = interface(&stand_in.interface);
            let resource =
                (lib.resource_create)(client, interface, stand_in.version as c_int, stand_in.id);
            if resource.is_null() {
                return Err(format!(
                    "libwayland refused a stand-in for {}",
                    stand_in.interface.name
                ));
            }
            (lib.resource_set_dispatcher)(
                resource,
                stand_in_request,
                std::ptr::null(),
                std::ptr::null_mut(),
                None,
            );
            recorder.note_interface(client, stand_in.id, interface);
            let desc: &'static InterfaceDesc = Box::leak(Box::new(InterfaceDesc {
                name: stand_in.interface.name.clone(),
                version: stand_in.interface.version,
                requests: stand_in.interface.requests.clone(),
                events: stand_in.interface.events.clone(),
            }));
            stand_ins.push((resource, desc));
            next = stand_in.id + 1;
        }
        for filler in fillers {
            (lib.resource_destroy)(filler);
        }
    }
    Ok(stand_ins)
}

/// Answers the configures apps haven't acknowledged yet. For each, bento sends the app's window
/// a fresh configure, and the app's late acknowledgement of the old serial is read as one of the
/// fresh one: see [`Recorder::set_translations`]. Serials first move past the old bento's, so that
/// the app never sees one go back.
pub fn retarget_configures(state: &mut State, replayed: &mut [Replayed], old_serial: u32) {
    loop {
        let serial = u32::from(SERIAL_COUNTER.next_serial());
        if serial.wrapping_sub(old_serial) as i32 >= 0 {
            break;
        }
    }

    let Some(recorder) = state.niri.recorder else {
        return;
    };
    let dh = state.niri.display_handle.clone();
    for app in replayed.iter_mut() {
        let mut pending = std::mem::take(&mut app.pending);
        pending.sort_by_key(|(_, serial)| *serial);
        let mut translations: Vec<(u32, u32, u32)> = Vec::new();
        for (role, old) in pending {
            let (object, surface_id) = match role {
                Role::Xdg(xdg, surface) => (xdg, surface),
                Role::Layer(layer, surface) => (layer, surface),
            };
            let Ok(surface) = app
                .client
                .object_from_protocol_id::<WlSurface>(&dh, surface_id)
            else {
                continue;
            };
            let sent = match role {
                Role::Xdg(..) => state.niri.resend_xdg_configure(&surface),
                Role::Layer(..) => state.niri.resend_layer_configure(&surface),
            };
            match sent {
                Some(new) => translations.push((object, old, u32::from(new))),
                None => debug!("surface {surface_id} has nothing to configure again"),
            }
        }
        recorder.set_translations(app.wl_client, translations);
    }
    state.refresh_and_flush_clients();
}

/// Lets go of the keyboard and the pointer, and of bento's idea of who has them: the apps last
/// heard from the old bento that they lost them, and get them back once they hear again.
pub fn forget_focus(state: &mut State) {
    let serial = SERIAL_COUNTER.next_serial();
    if let Some(keyboard) = state.niri.seat.get_keyboard() {
        keyboard.set_focus(state, None, serial);
    }
    // The window that has it stops being marked focused, as a focus change would unmark it.
    if let crate::niri::KeyboardFocus::Layout {
        surface: Some(surface),
    } = &state.niri.keyboard_focus
    {
        let surface = surface.clone();
        if let Some((mapped, _)) = state.niri.layout.find_window_and_output_mut(&surface) {
            mapped.set_is_focused(false);
        }
    }
    state.niri.keyboard_focus = crate::niri::KeyboardFocus::Layout { surface: None };
    if let Some(pointer) = state.niri.seat.get_pointer() {
        let event = smithay::input::pointer::MotionEvent {
            location: pointer.current_location(),
            serial,
            time: smithay::backend::input::InputTime::now(),
        };
        pointer.motion(state, None, &event);
        pointer.frame(state);
    }
    state.niri.pointer_contents = Default::default();
    // Only flushes: a refresh would hand the focus back before the apps can hear it.
    let _ = state.niri.display_handle.flush_clients();
}

/// Tells the apps carried over, which now hear bento, what they missed during the replay: who
/// has the keyboard and the pointer, and their windows' and panels' state.
pub fn catch_up(state: &mut State, apps: &[(Client, Vec<Role>)]) {
    state.update_keyboard_focus();
    state.refresh_pointer_contents();
    let dh = state.niri.display_handle.clone();
    for (client, roles) in apps {
        for role in roles {
            let (Role::Xdg(_, surface) | Role::Layer(_, surface)) = *role;
            let Ok(surface) = client.object_from_protocol_id::<WlSurface>(&dh, surface) else {
                continue;
            };
            match role {
                Role::Xdg(..) => {
                    if let Some(toplevel) = state
                        .niri
                        .xdg_shell_state
                        .toplevel_surfaces()
                        .iter()
                        .find(|t| t.wl_surface() == &surface)
                    {
                        toplevel.send_configure();
                    }
                }
                Role::Layer(..) => {
                    state.niri.resend_layer_configure(&surface);
                }
            }
        }
    }
    state.refresh_and_flush_clients();
}

/// Swaps an app's own socket in for the replay's connection, under libwayland.
pub fn swap_in(state: &mut State, app: Replayed) -> Result<(Client, Vec<Role>), String> {
    let lib = libwayland::lib().ok_or("libwayland-server can't be reached")?;
    state.niri.event_loop.remove(app.drain);
    // Everything bento has for the replay goes to it, and nowhere, before the app's socket takes
    // its place: what's left would reach the app, maybe cut mid-message. When a flush leaves
    // nothing to read, bento had nothing more. Only flushes: a refresh would hand the focus back
    // before the app can hear it.
    let mut rounds = 0;
    loop {
        let _ = state.niri.display_handle.flush_clients();
        if drain(&app.feed)? == 0 {
            break;
        }
        rounds += 1;
        if rounds > 10_000 {
            return Err(String::from("bento wouldn't stop talking to the replay"));
        }
    }

    // SAFETY: the client is live; its connection and its event loop's copy are both libwayland's
    // descriptors, which take the app's socket in their place, the same open file twice.
    unsafe {
        let display = state
            .niri
            .display_handle
            .backend_handle()
            .display_ptr()
            .cast();
        let conn = (lib.client_get_fd)(app.wl_client);
        let epoll = (lib.event_loop_get_fd)((lib.display_get_event_loop)(display));
        let copies = same_socket(conn)?;
        let registrations = epoll_registrations(epoll)?;
        for &fd in std::iter::once(&conn).chain(&copies) {
            if libc::dup2(app.arriving.socket.as_raw_fd(), fd) < 0 {
                return Err(err(io::Error::last_os_error()));
            }
        }
        for &fd in &copies {
            if let Some(&(events, data)) = registrations.get(&fd) {
                watch_again(epoll, fd, events, data)?;
            }
        }
    }
    state.niri.replaying.remove(&app.client.id());
    let held = match state.niri.recorder {
        Some(recorder) => {
            recorder.watch(app.wl_client, app.name);
            recorder.take_announcements(app.wl_client)
        }
        None => Vec::new(),
    };
    super::carried_over(&app.arriving, app.wl_client);
    drop(app.arriving);

    // SAFETY: the stand-ins are live, and get events their interfaces declare, without
    // arguments. The client is live.
    unsafe {
        for (resource, desc) in &app.stand_ins {
            let gone = desc.events.iter().position(|(name, signature)| {
                matches!(name.as_str(), "closed" | "removed" | "finished")
                    && wire::types(signature).count() == 0
            });
            if let Some(opcode) = gone {
                (lib.resource_post_event_array)(*resource, opcode as u32, std::ptr::null_mut());
            }
        }
        // Then what bento made for it during the replay, as bento announced it then: new objects
        // in the order bento numbered them, so their ids come next to the ones the app knows.
        for event in held {
            event.send(lib, app.wl_client);
        }
        // A selection it owned and couldn't claim again is gone, which it hears as the source's
        // cancelled.
        for &(selection, source) in &app.unclaimed {
            let (_, source_interface) = selection.interfaces();
            let resource = (lib.client_get_object)(app.wl_client, source);
            if resource.is_null()
                || str_from((lib.resource_get_class)(resource)) != source_interface
            {
                continue;
            }
            let cancelled = match selection {
                Selection::Clipboard => 2,
                Selection::Primary => 1,
            };
            (lib.resource_post_event_array)(resource, cancelled, std::ptr::null_mut());
        }
    }

    let dh = state.niri.display_handle.clone();
    for &surface_id in &app.popups {
        if let Ok(surface) = app
            .client
            .object_from_protocol_id::<WlSurface>(&dh, surface_id)
        {
            state.niri.dismiss_popup(&surface);
        }
    }
    let _ = state.niri.display_handle.flush_clients();
    Ok((app.client, app.roles))
}

/// Reads what bento sends the replay's connection whenever the event loop runs, until the app's
/// socket takes over. bento buffers only so much for a connection, and drops the app when that's
/// full; the replays of other apps keep it talking meanwhile.
fn drain_until_swap(state: &mut State, feed: &UnixStream) -> Result<RegistrationToken, String> {
    let reader = feed.try_clone().map_err(err)?;
    let watched = feed.try_clone().map_err(err)?;
    let source = Generic::new(watched, Interest::READ, Mode::Level);
    state
        .niri
        .event_loop
        .insert_source(source, move |_, _, _| match drain(&reader) {
            Ok(_) => Ok(PostAction::Continue),
            // The swap finds out.
            Err(_) => Ok(PostAction::Remove),
        })
        .map_err(|e| e.to_string())
}

/// Reads and drops what's waiting on `feed`, returning how much it was.
fn drain(feed: &UnixStream) -> Result<usize, String> {
    let mut buf = [0u8; 16 * 1024];
    let mut total = 0;
    loop {
        // Descriptors bento sends, like keymaps, are closed with what's read.
        match (&*feed).read(&mut buf) {
            Ok(0) => return Err(String::from("bento closed the connection")),
            Ok(n) => total += n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(total),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => (),
            Err(e) => return Err(err(e)),
        }
    }
}

/// The other descriptors of this process that are the same socket as `fd`.
fn same_socket(fd: RawFd) -> Result<Vec<RawFd>, String> {
    let inode = fs::metadata(format!("/proc/self/fd/{fd}"))
        .map_err(err)?
        .ino();
    let mut copies = Vec::new();
    for entry in fs::read_dir("/proc/self/fd").map_err(err)? {
        let Ok(entry) = entry else { continue };
        let Some(other) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<RawFd>().ok())
        else {
            continue;
        };
        if other == fd {
            continue;
        }
        if fs::metadata(entry.path()).is_ok_and(|m| m.ino() == inode && m.file_type().is_socket()) {
            copies.push(other);
        }
    }
    Ok(copies)
}

/// Has an epoll instance watch `fd` again, whose open file is another one now.
#[cfg(target_os = "linux")]
fn watch_again(epoll: RawFd, fd: RawFd, events: u32, data: u64) -> Result<(), String> {
    let mut event = libc::epoll_event { events, u64: data };
    // SAFETY: only passes the event, which outlives the call.
    if unsafe { libc::epoll_ctl(epoll, libc::EPOLL_CTL_ADD, fd, &mut event) } < 0 {
        return Err(err(io::Error::last_os_error()));
    }
    Ok(())
}

/// Restarts are refused where there's no epoll.
#[cfg(not(target_os = "linux"))]
fn watch_again(_epoll: RawFd, _fd: RawFd, _events: u32, _data: u64) -> Result<(), String> {
    Err(String::from("there's no epoll here"))
}

/// What an epoll instance watches: for each descriptor, its events and data.
fn epoll_registrations(epoll: RawFd) -> Result<HashMap<RawFd, (u32, u64)>, String> {
    let info = fs::read_to_string(format!("/proc/self/fdinfo/{epoll}")).map_err(err)?;
    let mut registrations = HashMap::new();
    for line in info.lines() {
        let mut words = line.split_whitespace();
        if words.next() != Some("tfd:") {
            continue;
        }
        let fd = words.next().and_then(|w| w.parse().ok());
        let mut events = None;
        let mut data = None;
        while let Some(word) = words.next() {
            match word {
                "events:" => events = words.next().and_then(|w| u32::from_str_radix(w, 16).ok()),
                "data:" => data = words.next().and_then(|w| u64::from_str_radix(w, 16).ok()),
                _ => (),
            }
        }
        if let (Some(fd), Some(events), Some(data)) = (fd, events, data) {
            registrations.insert(fd, (events, data));
        }
    }
    Ok(registrations)
}
