//! Writes down what each app asked bento for, so that a new bento can be asked the same and end
//! up where this one is.
//!
//! libwayland's protocol logger shows every request before bento handles it. For each app, this
//! keeps the requests that still matter: the ones that made its live objects, the latest of each
//! kind on each live object, all of the kinds that add up (like a region's rectangles), and
//! whatever those depend on, like a buffer that was destroyed but is still on screen, with the
//! request that destroyed it. A sweep every so often throws away the rest, so that the record
//! stays about as big as the app's live state.
//!
//! The objects that bento itself made for the app, like clipboard offers, have no request to
//! replay: they're written down with their interface, for stand-ins to take their ids.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::os::fd::{AsRawFd as _, BorrowedFd, OwnedFd};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use smithay::reexports::rustix::io::fcntl_dupfd_cloexec;

use super::libwayland::{
    self, str_from, wl_argument, wl_array, wl_interface, wl_list, wl_listener, wl_message,
    wl_protocol_logger_message, Client, Lib, Resource, LOGGER_EVENT, LOGGER_REQUEST,
    SERVER_ID_START,
};
use super::wire::{self, Type};

/// How many requests an app sends between sweeps of its record.
const SWEEP_EVERY: usize = 4096;

/// How long after a restart bento keeps the latest events it sent an app it carried over, to log
/// if the app leaves meanwhile, and how many.
const WATCH_FOR: Duration = Duration::from_secs(60);
const WATCHED_EVENTS: usize = 24;

/// One life of an object id: apps reuse the ids of destroyed objects.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Key {
    id: u32,
    life: u32,
}

/// What a request's kind says about replaying it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Policy {
    /// Only the latest one on an object matters.
    Latest,
    /// Each one adds to the object's state, like a region's rectangles.
    All,
    /// Only the latest matters, but the app counts how many it sent, which the replay matches.
    Counted,
    /// Of the moment, like a drag or a cursor change, or answered by the replay itself, like
    /// acknowledging a configure.
    Never,
}

fn policy(interface: &str, request: &str) -> Policy {
    match (interface, request) {
        ("wl_surface", "damage" | "damage_buffer")
        | ("wl_pointer", "set_cursor")
        | ("xdg_toplevel", "move" | "resize" | "show_window_menu")
        | ("xdg_popup", "grab")
        | ("xdg_wm_base", "pong")
        | ("xdg_surface" | "zwlr_layer_surface_v1", "ack_configure")
        | ("wl_data_device", "start_drag" | "set_selection")
        | ("wl_data_offer", "accept" | "finish" | "set_actions")
        | ("zwp_primary_selection_device_v1", "set_selection")
        | (
            "zwlr_data_control_device_v1" | "ext_data_control_device_v1",
            "set_selection" | "set_primary_selection",
        )
        | ("wp_cursor_shape_device_v1", "set_shape")
        | ("zwlr_gamma_control_v1", "set_gamma")
        | ("xdg_activation_v1", "activate")
        | ("xdg_activation_token_v1", _)
        | ("zwlr_screencopy_frame_v1", "copy" | "copy_with_damage")
        | ("ext_image_copy_capture_frame_v1", "capture") => Policy::Never,
        // A receiving end, which the sending app waits to see closed.
        (_, "receive") => Policy::Never,
        ("wl_region", "add" | "subtract")
        | (
            "wl_data_source"
            | "zwp_primary_selection_source_v1"
            | "zwlr_data_control_source_v1"
            | "ext_data_control_source_v1",
            "offer",
        )
        | ("zwp_linux_buffer_params_v1", "add") => Policy::All,
        ("zwp_text_input_v3", "commit") => Policy::Counted,
        _ => Policy::Latest,
    }
}

struct Entry {
    seq: u64,
    target: Key,
    interface: String,
    name: String,
    signature: String,
    bytes: Vec<u8>,
    fds: Vec<OwnedFd>,
    refs: Vec<Key>,
    creates: Vec<(Key, String)>,
    policy: Policy,
}

struct Object {
    interface: String,
    version: u32,
    alive: bool,
    /// The request that made it, for objects the app made.
    created_by: Option<u64>,
    /// The request on it that destroyed it.
    destroyed_by: Option<u64>,
    /// For objects bento made, their interface, which an event naming them carried.
    interface_ptr: Option<*const wl_interface>,
}

/// An app, as the record keeps it.
pub struct ClientLog {
    /// What bento knows of the app from when it connected.
    pub info: ClientInfo,
    entries: Vec<Entry>,
    objects: HashMap<Key, Object>,
    /// The current life of each id.
    lives: HashMap<u32, u32>,
    next_seq: u64,
    /// The request being handled.
    current: Option<(u64, Key)>,
    since_sweep: usize,
    /// Configures sent and not yet acknowledged, by the id of the object they're on.
    pending_configures: HashMap<u32, Vec<u32>>,
    /// How many times the app sent each `Counted` request on each object.
    counts: HashMap<(Key, String), u32>,
    /// A request the record couldn't keep, which makes the app impossible to carry over.
    problem: Option<String>,
    /// The global each `wl_output` was bound from, and the monitor it names.
    output_globals: HashMap<Key, u32>,
    output_names: HashMap<Key, String>,
    /// For an app carried over: configure serials of the old bento it may still acknowledge,
    /// by the object, each with the serial of the configure this bento sent in its place.
    translations: HashMap<u32, Vec<(u32, u32)>>,
    /// One past the highest id the app ever gave an object: its ids for new objects are below
    /// this, or this.
    next_id: u32,
    /// The selections the app owns, by the source that offers each: the app goes on offering it
    /// until bento tells the source it's cancelled.
    selections: HashMap<Selection, Key>,
    /// For an app just carried over, the latest events bento sent it.
    watch: Option<Watch>,
    /// While a restart replays the app, what bento announces to it about objects of bento's.
    held: Option<Held>,
}

/// What bento announces to an app about objects of bento's during its replay, like the tablets
/// of a tablet seat, held for the app: what bento sends the replay goes nowhere, and an app that
/// later hears about an object it never heard of, or gets one out of order, may give up.
#[derive(Default)]
struct Held {
    /// The objects bento made for the app during the replay.
    made: HashSet<u32>,
    events: Vec<HeldEvent>,
}

/// An event held for an app, with its arguments copied out of libwayland's.
pub struct HeldEvent {
    sender: Named,
    opcode: u32,
    args: Vec<HeldArg>,
}

/// An object by id and interface, looked up again when the event goes out: an id may go to
/// another object meanwhile. The interface's name lives as long as bento.
#[derive(Clone, Copy)]
struct Named {
    id: u32,
    interface: *const c_char,
}

impl Named {
    /// # Safety
    ///
    /// `resource` must be live.
    unsafe fn of(lib: &Lib, resource: *mut Resource) -> Self {
        // SAFETY: the caller vouches for the resource.
        unsafe {
            Self {
                id: (lib.resource_get_id)(resource),
                interface: (lib.resource_get_class)(resource),
            }
        }
    }

    /// The object, if it's still there.
    ///
    /// # Safety
    ///
    /// `client` must be live.
    unsafe fn find(self, lib: &Lib, client: *mut Client) -> Option<*mut Resource> {
        // SAFETY: the caller vouches for the client, and interface names live as long as bento.
        unsafe {
            let resource = (lib.client_get_object)(client, self.id);
            let same = !resource.is_null()
                && str_from((lib.resource_get_class)(resource)) == str_from(self.interface);
            same.then_some(resource)
        }
    }
}

enum HeldArg {
    Int(i32),
    Uint(u32),
    Fixed(i32),
    Str(Option<CString>),
    Object(Option<Named>),
    NewId(Named),
    Array(Vec<u8>),
    Fd(OwnedFd),
}

impl Held {
    /// Holds the event if it makes one of bento's objects, or is about one made during the
    /// replay.
    ///
    /// # Safety
    ///
    /// The arguments must be the ones libwayland logs for an event on `resource`.
    unsafe fn note(
        &mut self,
        lib: &Lib,
        resource: *mut Resource,
        opcode: u32,
        message: &wl_message,
        args: &[wl_argument],
    ) {
        // SAFETY: the caller vouches for the arguments, and the signature says which field of each
        // is set.
        unsafe {
            let sender = Named::of(lib, resource);
            let types: Vec<Type> = wire::types(str_from(message.signature)).collect();
            let object =
                |arg: &wl_argument| (!arg.o.is_null()).then(|| Named::of(lib, arg.o.cast()));
            let concerned = self.made.contains(&sender.id)
                || types.iter().zip(args).any(|(ty, arg)| match ty {
                    Type::NewId => true,
                    Type::Object => object(arg).is_some_and(|o| self.made.contains(&o.id)),
                    _ => false,
                });
            if !concerned {
                return;
            }

            let mut held = Vec::with_capacity(args.len());
            for (ty, arg) in types.iter().zip(args) {
                held.push(match ty {
                    Type::Int => HeldArg::Int(arg.i),
                    Type::Uint => HeldArg::Uint(arg.u),
                    Type::Fixed => HeldArg::Fixed(arg.f),
                    Type::Str if arg.s.is_null() => HeldArg::Str(None),
                    Type::Str => HeldArg::Str(Some(CStr::from_ptr(arg.s).to_owned())),
                    Type::Object => HeldArg::Object(object(arg)),
                    Type::NewId => {
                        // Logged after marshalling: libwayland has the new object's id here.
                        let made =
                            (lib.client_get_object)((lib.resource_get_client)(resource), arg.n);
                        if made.is_null() {
                            return;
                        }
                        self.made.insert(arg.n);
                        HeldArg::NewId(Named::of(lib, made))
                    }
                    Type::Array if arg.a.is_null() => HeldArg::Array(Vec::new()),
                    Type::Array => {
                        let array = &*arg.a;
                        let data = std::slice::from_raw_parts(array.data.cast::<u8>(), array.size);
                        HeldArg::Array(data.to_vec())
                    }
                    Type::Fd => match fcntl_dupfd_cloexec(BorrowedFd::borrow_raw(arg.h), 0) {
                        Ok(fd) => HeldArg::Fd(fd),
                        Err(err) => {
                            warn!("not holding an event for an app carried over: {err}");
                            return;
                        }
                    },
                });
            }
            self.events.push(HeldEvent {
                sender,
                opcode,
                args: held,
            });
        }
    }
}

impl HeldEvent {
    /// Sends the event to `client`, if what it names is still there.
    ///
    /// # Safety
    ///
    /// `client` must be live.
    pub unsafe fn send(self, lib: &Lib, client: *mut Client) {
        // SAFETY: the client is live, and so are the resources libwayland finds for it. The
        // strings and arrays outlive the call, and libwayland copies them and the descriptors.
        unsafe {
            let Some(sender) = self.sender.find(lib, client) else {
                return;
            };
            let mut arrays: Vec<wl_array> = Vec::new();
            for arg in &self.args {
                if let HeldArg::Array(data) = arg {
                    arrays.push(wl_array {
                        size: data.len(),
                        alloc: data.len(),
                        data: data.as_ptr().cast_mut().cast(),
                    });
                }
            }
            let mut arrays = arrays.iter_mut();
            let mut args = Vec::with_capacity(self.args.len());
            for arg in &self.args {
                args.push(match arg {
                    HeldArg::Int(i) => wl_argument { i: *i },
                    HeldArg::Uint(u) => wl_argument { u: *u },
                    HeldArg::Fixed(f) => wl_argument { f: *f },
                    HeldArg::Str(s) => wl_argument {
                        s: s.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                    },
                    HeldArg::Object(None) => wl_argument {
                        o: std::ptr::null_mut(),
                    },
                    // Gone since, the event would name nothing.
                    HeldArg::Object(Some(named)) | HeldArg::NewId(named) => {
                        let Some(object) = named.find(lib, client) else {
                            return;
                        };
                        wl_argument { o: object.cast() }
                    }
                    HeldArg::Array(_) => wl_argument {
                        a: arrays.next().unwrap(),
                    },
                    HeldArg::Fd(fd) => wl_argument { h: fd.as_raw_fd() },
                });
            }
            (lib.resource_post_event_array)(sender, self.opcode, args.as_mut_ptr());
        }
    }
}

/// The latest events bento sent an app it just carried over, which bento logs if the app leaves
/// soon after: an app that can't make sense of one of them leaves, and says little about why.
struct Watch {
    app: String,
    since: Instant,
    events: VecDeque<SentEvent>,
}

/// An event, as a watch keeps it: the pointers are into protocol tables that live as long as
/// bento, read only when the watch is logged.
#[derive(Clone, Copy)]
struct SentEvent {
    object: u32,
    interface: *const c_char,
    message: *const wl_message,
    /// Its first number, object and new object arguments, as numbers, and how many of them.
    args: [u32; 4],
    count: usize,
}

impl Watch {
    fn note(
        &mut self,
        lib: &Lib,
        resource: *mut Resource,
        message: &wl_message,
        args: &[wl_argument],
    ) {
        let mut numbers = [0; 4];
        let mut count = 0;
        // SAFETY: libwayland's resource, strings and arguments live through the logger call, and
        // the signature says which field of each argument is set.
        unsafe {
            let signature = str_from(message.signature);
            for (ty, arg) in wire::types(signature).zip(args) {
                let number = match ty {
                    Type::Object if arg.o.is_null() => 0,
                    Type::Object => (lib.resource_get_id)(arg.o),
                    Type::NewId => arg.n,
                    Type::Uint => arg.u,
                    Type::Int | Type::Fixed => arg.i as u32,
                    _ => continue,
                };
                if count < numbers.len() {
                    numbers[count] = number;
                    count += 1;
                }
            }
            if self.events.len() == WATCHED_EVENTS {
                self.events.pop_front();
            }
            self.events.push_back(SentEvent {
                object: (lib.resource_get_id)(resource),
                interface: (lib.resource_get_class)(resource),
                message,
                args: numbers,
                count,
            });
        }
    }

    /// The events, oldest first, one per line.
    fn events(&self) -> String {
        let mut lines = String::new();
        for event in &self.events {
            // SAFETY: protocol tables live as long as bento.
            let (interface, name) =
                unsafe { (str_from(event.interface), str_from((*event.message).name)) };
            let ids: Vec<String> = event.args[..event.count]
                .iter()
                .map(u32::to_string)
                .collect();
            lines.push_str(&format!(
                "\n  {interface}#{}.{name}({})",
                event.object,
                ids.join(", ")
            ));
        }
        lines
    }
}

/// What bento knows of an app from when it connected.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientInfo {
    pub restricted: bool,
    pub credentials_unknown: bool,
    pub app_id: Option<String>,
}

/// A request to replay.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub target: u32,
    pub interface: String,
    pub name: String,
    pub signature: String,
    /// How many bytes of the stream it takes.
    pub len: u32,
    /// How many descriptors it takes.
    pub fds: u32,
    /// The objects it makes, with their interfaces.
    pub creates: Vec<(u32, String)>,
    /// How many times to send it.
    pub times: u32,
}

/// An interface, to make stand-ins of.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterfaceDesc {
    pub name: String,
    pub version: u32,
    /// Name and signature of each request.
    pub requests: Vec<(String, String)>,
    /// Name and signature of each event.
    pub events: Vec<(String, String)>,
}

/// An object bento made for the app, which a stand-in takes the place of.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StandIn {
    pub id: u32,
    pub version: u32,
    pub interface: InterfaceDesc,
}

/// An app's record, ready for a new bento to replay.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub requests: Vec<Request>,
    /// The requests, back to back, as hex.
    pub stream: String,
    pub stand_ins: Vec<StandIn>,
    /// Configures the app was sent and hasn't acknowledged, by the object they're on.
    pub pending_configures: Vec<(u32, Vec<u32>)>,
    /// The monitors the app bound, as the global's name and the monitor's.
    pub outputs: Vec<(u32, String)>,
    /// The selections the app owns, by name, with the source that offers each.
    pub selections: Vec<(String, u32)>,
    /// One past the highest id the app ever gave an object. The app may give a new object any
    /// id below it that's free, not only the next one after its live objects.
    pub next_id: u32,
}

impl ClientLog {
    fn new(info: ClientInfo) -> Self {
        Self {
            info,
            entries: Vec::new(),
            objects: HashMap::new(),
            lives: HashMap::new(),
            next_seq: 0,
            current: None,
            since_sweep: 0,
            pending_configures: HashMap::new(),
            counts: HashMap::new(),
            problem: None,
            output_globals: HashMap::new(),
            output_names: HashMap::new(),
            translations: HashMap::new(),
            // The display is object 1.
            next_id: 2,
            selections: HashMap::new(),
            watch: None,
            held: None,
        }
    }

    /// The serial an acknowledgement of `serial` on `object` stands for in this bento: a
    /// carried-over app may acknowledge a configure the old bento sent.
    fn translate(&mut self, object: u32, serial: u32) -> Option<u32> {
        let translations = self.translations.get_mut(&object)?;
        let index = translations.iter().position(|(old, _)| *old == serial)?;
        let new = translations[index].1;
        // Acknowledging a configure acknowledges the ones before it.
        translations.drain(..=index);
        Some(new)
    }

    fn key(&self, id: u32) -> Key {
        Key {
            id,
            life: self.lives.get(&id).copied().unwrap_or(0),
        }
    }

    fn new_life(&mut self, id: u32) -> Key {
        let life = self.lives.entry(id).or_insert(0);
        *life += 1;
        Key { id, life: *life }
    }

    unsafe fn request(
        &mut self,
        lib: &Lib,
        resource: *mut Resource,
        opcode: u16,
        message: &wl_message,
        args: &[wl_argument],
    ) {
        // SAFETY: libwayland's strings and arguments live through the logger call.
        unsafe {
            let id = (lib.resource_get_id)(resource);
            let interface = str_from((lib.resource_get_class)(resource));
            let name = str_from(message.name);
            let signature = str_from(message.signature);
            let target = self.key(id);
            let seq = self.next_seq;
            self.next_seq += 1;
            self.current = Some((seq, target));

            if name == "ack_configure"
                && matches!(interface, "xdg_surface" | "zwlr_layer_surface_v1")
            {
                let serial = args.first().map(|a| a.u).unwrap_or(0);
                if let Some(pending) = self.pending_configures.get_mut(&id) {
                    pending.retain(|s| s.wrapping_sub(serial) as i32 > 0);
                }
            }

            let creates_objects = wire::types(signature).any(|t| t == Type::NewId);
            let mut policy = policy(interface, name);
            if creates_objects {
                // What makes an object is replayed for as long as the object matters.
                policy = Policy::Latest;
            }
            if policy == Policy::Never {
                return;
            }
            if policy == Policy::Counted {
                *self.counts.entry((target, name.to_owned())).or_default() += 1;
            }

            let encoded = match wire::encode(lib, id, opcode, signature, args) {
                Ok(encoded) => encoded,
                Err(err) => {
                    self.problem = Some(format!("{interface}.{name}: {err}"));
                    return;
                }
            };

            let mut creates = Vec::new();
            for &(new_id, index) in &encoded.new_ids {
                if new_id < SERVER_ID_START {
                    self.next_id = self.next_id.max(new_id + 1);
                }
                let ty = *message.types.add(index);
                let created_interface = if ty.is_null() {
                    // An untyped new id, like a bind's: its interface is the string before it.
                    let string = index.checked_sub(2).and_then(|i| args.get(i));
                    string.map(|s| str_from(s.s)).unwrap_or("").to_owned()
                } else {
                    str_from((*ty).name).to_owned()
                };
                let key = self.new_life(new_id);
                self.objects.insert(
                    key,
                    Object {
                        interface: created_interface.clone(),
                        version: 0,
                        alive: false,
                        created_by: Some(seq),
                        destroyed_by: None,
                        interface_ptr: None,
                    },
                );
                if created_interface == "wl_output" && name == "bind" {
                    if let Some(global) = args.first() {
                        self.output_globals.insert(key, global.u);
                    }
                }
                creates.push((key, created_interface));
            }

            let mut fds = Vec::new();
            for &fd in &encoded.fds {
                match fcntl_dupfd_cloexec(BorrowedFd::borrow_raw(fd), 0) {
                    Ok(fd) => fds.push(fd),
                    Err(err) => {
                        self.problem = Some(format!("{interface}.{name}: {err}"));
                        return;
                    }
                }
            }
            let refs = encoded
                .objects
                .iter()
                .filter(|&&id| id != 0)
                .map(|&id| self.key(id))
                .collect();

            self.entries.push(Entry {
                seq,
                target,
                interface: interface.to_owned(),
                name: name.to_owned(),
                signature: signature.to_owned(),
                bytes: encoded.bytes,
                fds,
                refs,
                creates,
                policy,
            });
        }

        self.since_sweep += 1;
        if self.since_sweep >= SWEEP_EVERY {
            self.sweep();
        }
    }

    unsafe fn event(
        &mut self,
        lib: &Lib,
        resource: *mut Resource,
        message: &wl_message,
        args: &[wl_argument],
    ) {
        // SAFETY: libwayland's strings and arguments live through the logger call.
        unsafe {
            let name = str_from(message.name);
            let signature = str_from(message.signature);
            if name == "name" && str_from((lib.resource_get_class)(resource)) == "wl_output" {
                let id = (lib.resource_get_id)(resource);
                if let Some(arg) = args.first() {
                    self.output_names
                        .insert(self.key(id), str_from(arg.s).to_owned());
                }
            }
            if name == "configure" {
                let interface = str_from((lib.resource_get_class)(resource));
                if matches!(interface, "xdg_surface" | "zwlr_layer_surface_v1") {
                    let id = (lib.resource_get_id)(resource);
                    let serial = args.first().map(|a| a.u).unwrap_or(0);
                    self.pending_configures.entry(id).or_default().push(serial);
                }
            }
            // An event naming an object bento just made carries the object's interface.
            for (index, ty) in wire::types(signature).enumerate() {
                if ty != Type::NewId {
                    continue;
                }
                let Some(arg) = args.get(index) else { break };
                let interface = *message.types.add(index);
                let key = self.key(arg.n);
                if let (Some(object), false) = (self.objects.get_mut(&key), interface.is_null()) {
                    object.interface_ptr = Some(interface);
                }
            }
        }
    }

    fn created(&mut self, id: u32, interface: &str, version: u32) -> Key {
        let key = self.key(id);
        match self.objects.get_mut(&key) {
            // The request that makes it was written down just before.
            Some(object) if !object.alive && object.created_by.is_some() => {
                object.alive = true;
                object.version = version;
                object.interface = interface.to_owned();
                key
            }
            _ => {
                let key = self.new_life(id);
                self.objects.insert(
                    key,
                    Object {
                        interface: interface.to_owned(),
                        version,
                        alive: true,
                        created_by: None,
                        destroyed_by: None,
                        interface_ptr: None,
                    },
                );
                key
            }
        }
    }

    fn destroyed(&mut self, key: Key) {
        let destroyed_by = self
            .current
            .filter(|(_, target)| *target == key)
            .map(|(seq, _)| seq);
        if let Some(object) = self.objects.get_mut(&key) {
            object.alive = false;
            object.destroyed_by = destroyed_by;
        }
    }

    /// The requests that rebuild the app's live state, in the order it sent them, and the
    /// objects nothing can rebuild that some of them need.
    fn needed(&self) -> (HashSet<u64>, HashSet<Key>) {
        let by_seq: HashMap<u64, &Entry> = self.entries.iter().map(|e| (e.seq, e)).collect();
        let mut by_target: HashMap<Key, Vec<&Entry>> = HashMap::new();
        for entry in &self.entries {
            if entry.creates.is_empty() {
                by_target.entry(entry.target).or_default().push(entry);
            }
        }

        let mut needed_objects = HashSet::new();
        let mut needed = HashSet::new();
        let mut unreplayable = HashSet::new();
        let mut stack: Vec<Key> = self
            .objects
            .iter()
            .filter(|(_, o)| o.alive)
            .map(|(k, _)| *k)
            .collect();
        // The display is there from the start.
        stack.push(self.key(1));

        while let Some(key) = stack.pop() {
            if !needed_objects.insert(key) {
                continue;
            }
            let mut take = |seq: u64, stack: &mut Vec<Key>| {
                if needed.insert(seq) {
                    let entry = by_seq[&seq];
                    stack.push(entry.target);
                    stack.extend(entry.refs.iter().copied());
                    // What it makes is made again, and has to end again if it ended.
                    stack.extend(entry.creates.iter().map(|(k, _)| *k));
                }
            };
            if let Some(object) = self.objects.get(&key) {
                if let Some(seq) = object.created_by {
                    take(seq, &mut stack);
                }
                if !object.alive {
                    match object.destroyed_by {
                        Some(seq) => take(seq, &mut stack),
                        None if key.id < SERVER_ID_START && key.id != 1 => {
                            unreplayable.insert(key);
                        }
                        None => (),
                    }
                }
            }
            let Some(entries) = by_target.get(&key) else {
                continue;
            };
            let mut latest: HashMap<&str, u64> = HashMap::new();
            for entry in entries {
                match entry.policy {
                    Policy::All => take(entry.seq, &mut stack),
                    Policy::Latest | Policy::Counted => {
                        latest.insert(&entry.name, entry.seq);
                    }
                    Policy::Never => (),
                }
            }
            for seq in latest.into_values() {
                take(seq, &mut stack);
            }
        }
        (needed, unreplayable)
    }

    /// Throws away the requests that no longer matter.
    fn sweep(&mut self) {
        self.since_sweep = 0;
        let (needed, _) = self.needed();
        self.entries.retain(|e| needed.contains(&e.seq));
        let mut used: HashSet<Key> = HashSet::new();
        for entry in &self.entries {
            used.insert(entry.target);
            used.extend(entry.refs.iter().copied());
            used.extend(entry.creates.iter().map(|(k, _)| *k));
        }
        self.objects.retain(|k, o| o.alive || used.contains(k));
        let objects = &self.objects;
        self.output_globals.retain(|k, _| objects.contains_key(k));
        self.output_names.retain(|k, _| objects.contains_key(k));
        let objects = &self.objects;
        self.counts
            .retain(|(k, _), _| objects.get(k).is_some_and(|o| o.alive));
        let lives = &self.lives;
        self.pending_configures.retain(|id, _| {
            let key = Key {
                id: *id,
                life: lives.get(id).copied().unwrap_or(0),
            };
            objects.get(&key).is_some_and(|o| o.alive)
        });
    }

    /// The record for a new bento to replay, with the descriptors it takes, in order.
    ///
    /// # Safety
    ///
    /// `client` must be this app's live `wl_client`.
    unsafe fn export(
        &mut self,
        lib: &Lib,
        client: *mut Client,
    ) -> Result<(Record, Vec<OwnedFd>), String> {
        if let Some(problem) = &self.problem {
            return Err(problem.clone());
        }

        // libwayland knows best what's alive, in case a destroy went unnoticed.
        let mut live = HashMap::new();
        // SAFETY: the client is live, and its resources with it.
        unsafe {
            for resource in libwayland::resources(lib, client) {
                let id = (lib.resource_get_id)(resource);
                live.insert(id, resource);
            }
        }
        for (key, object) in &mut self.objects {
            let current = self.lives.get(&key.id).copied().unwrap_or(0) == key.life;
            if object.alive && !(current && live.contains_key(&key.id)) {
                object.alive = false;
            }
        }
        for (&id, &resource) in &live {
            let key = self.key(id);
            if id != 1 && !self.objects.get(&key).is_some_and(|o| o.alive) {
                // SAFETY: the resource is live.
                let interface = unsafe { str_from((lib.resource_get_class)(resource)) };
                if id < SERVER_ID_START {
                    return Err(format!(
                        "{interface} {id} was made out of the record's sight"
                    ));
                }
                let version = unsafe { (lib.resource_get_version)(resource) } as u32;
                self.created(id, interface, version);
            }
        }

        let (needed, unreplayable) = self.needed();
        let mut requests = Vec::new();
        let mut stream = String::new();
        let mut fds = Vec::new();
        let mut entries: Vec<&mut Entry> = self
            .entries
            .iter_mut()
            .filter(|e| needed.contains(&e.seq))
            .collect();
        entries.sort_by_key(|e| e.seq);
        for entry in entries {
            let names_lost = entry.refs.iter().any(|k| unreplayable.contains(k));
            let makes_lost = entry.creates.iter().any(|(k, _)| unreplayable.contains(k));
            if makes_lost || (names_lost && !entry.creates.is_empty()) {
                return Err(format!(
                    "{}.{} can't be replayed: it involves something that can't be rebuilt",
                    entry.interface, entry.name
                ));
            }
            if names_lost {
                // What it set is lost, like an input region whose region is gone.
                continue;
            }
            let times = match entry.policy {
                Policy::Counted => self
                    .counts
                    .get(&(entry.target, entry.name.clone()))
                    .copied()
                    .unwrap_or(1),
                _ => 1,
            };
            for byte in &entry.bytes {
                stream.push_str(&format!("{byte:02x}"));
            }
            for fd in &entry.fds {
                fds.push(fd.try_clone().map_err(|err| err.to_string())?);
            }
            requests.push(Request {
                target: entry.target.id,
                interface: entry.interface.clone(),
                name: entry.name.clone(),
                signature: entry.signature.clone(),
                len: entry.bytes.len() as u32,
                fds: entry.fds.len() as u32,
                creates: entry
                    .creates
                    .iter()
                    .map(|(k, i)| (k.id, i.clone()))
                    .collect(),
                times,
            });
        }

        let mut stand_ins = Vec::new();
        for (key, object) in &self.objects {
            if !object.alive || key.id < SERVER_ID_START {
                continue;
            }
            match object.interface_ptr {
                // SAFETY: interfaces are static, in libwayland or in the protocols' bindings.
                Some(ptr) => stand_ins.push(StandIn {
                    id: key.id,
                    version: object.version,
                    interface: unsafe { describe(ptr) },
                }),
                None => debug!(
                    "no stand-in for {} {}: no event carried its interface",
                    object.interface, key.id
                ),
            }
        }
        stand_ins.sort_by_key(|s| s.id);

        let pending_configures = self
            .pending_configures
            .iter()
            .filter(|(id, serials)| !serials.is_empty() && live.contains_key(id))
            .map(|(id, serials)| (*id, serials.clone()))
            .collect();

        let outputs = self
            .output_globals
            .iter()
            .filter(|(key, _)| self.objects.get(key).is_some_and(|o| o.alive))
            .filter_map(|(key, &global)| Some((global, self.output_names.get(key)?.clone())))
            .collect();

        Ok((
            Record {
                requests,
                stream,
                stand_ins,
                pending_configures,
                outputs,
                selections: self
                    .selections
                    .iter()
                    .filter(|(_, key)| self.objects.get(key).is_some_and(|o| o.alive))
                    .map(|(selection, key)| (selection.name().to_owned(), key.id))
                    .collect(),
                next_id: self.next_id,
            },
            fds,
        ))
    }
}

/// Copies an interface's description out of libwayland's.
unsafe fn describe(interface: *const wl_interface) -> InterfaceDesc {
    // SAFETY: the caller vouches for the interface.
    unsafe {
        let interface = &*interface;
        let messages = |ptr: *const wl_message, count: c_int| {
            (0..count.max(0) as usize)
                .map(|i| {
                    let m = &*ptr.add(i);
                    (
                        str_from(m.name).to_owned(),
                        str_from(m.signature).to_owned(),
                    )
                })
                .collect()
        };
        InterfaceDesc {
            name: str_from(interface.name).to_owned(),
            version: interface.version as u32,
            requests: messages(interface.methods, interface.method_count),
            events: messages(interface.events, interface.event_count),
        }
    }
}

/// Every app of one bento, as the record keeps them.
pub struct Recorder {
    lib: &'static Lib,
    display: *mut libwayland::Display,
    clients: RefCell<HashMap<usize, ClientLog>>,
    /// The selection the request being handled asks for: the app, the selection, and its source.
    /// Whether bento takes it, only bento's selection handler hears.
    asked_selection: Cell<Option<(usize, Selection, Option<Key>)>>,
}

/// A selection an app can own, by the name a record gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Selection {
    Clipboard,
    Primary,
}

impl Selection {
    pub fn name(self) -> &'static str {
        match self {
            Selection::Clipboard => "clipboard",
            Selection::Primary => "primary",
        }
    }

    /// The interface of the devices that set it, and of its sources.
    pub fn interfaces(self) -> (&'static str, &'static str) {
        match self {
            Selection::Clipboard => ("wl_data_device", "wl_data_source"),
            Selection::Primary => (
                "zwp_primary_selection_device_v1",
                "zwp_primary_selection_source_v1",
            ),
        }
    }

    pub fn by_name(name: &str) -> Option<Self> {
        [Selection::Clipboard, Selection::Primary]
            .into_iter()
            .find(|s| s.name() == name)
    }

    fn by_device(interface: &str) -> Option<Self> {
        [Selection::Clipboard, Selection::Primary]
            .into_iter()
            .find(|s| s.interfaces().0 == interface)
    }

    fn by_source(interface: &str) -> Option<Self> {
        [Selection::Clipboard, Selection::Primary]
            .into_iter()
            .find(|s| s.interfaces().1 == interface)
    }
}

#[repr(C)]
struct ClientListener {
    listener: wl_listener,
    recorder: *const Recorder,
    client: *mut Client,
    /// For the listener of the client going away: the other listener, to free with it.
    created: *mut ClientListener,
}

#[repr(C)]
struct ResourceListener {
    listener: wl_listener,
    recorder: *const Recorder,
    client: *mut Client,
    key: Key,
}

fn empty_list() -> wl_list {
    wl_list {
        prev: std::ptr::null_mut(),
        next: std::ptr::null_mut(),
    }
}

impl Recorder {
    /// Starts recording what the apps of `display` ask. It lives as long as bento.
    ///
    /// # Safety
    ///
    /// `display` must be a live `wl_display` that outlives bento's use of it.
    pub unsafe fn install(display: *mut libwayland::Display) -> Option<&'static Recorder> {
        // Only a restart needs it, which is refused elsewhere.
        if cfg!(not(target_os = "linux")) {
            return None;
        }
        let lib = libwayland::lib()?;
        let recorder: &'static Recorder = Box::leak(Box::new(Recorder {
            lib,
            display,
            clients: RefCell::new(HashMap::new()),
            asked_selection: Cell::new(None),
        }));
        // SAFETY: the recorder lives forever, so the logger never outlives it.
        unsafe {
            (lib.display_add_protocol_logger)(
                display,
                log,
                (recorder as *const Recorder).cast_mut().cast(),
            );
        }
        Some(recorder)
    }

    pub fn lib(&self) -> &'static Lib {
        self.lib
    }

    pub fn display(&self) -> *mut libwayland::Display {
        self.display
    }

    /// The `wl_client` libwayland made for the socket `fd`.
    pub fn client_with_fd(&self, fd: i32) -> Option<*mut Client> {
        // SAFETY: the display lives as long as bento.
        unsafe {
            libwayland::clients(self.lib, self.display)
                .into_iter()
                .find(|&client| (self.lib.client_get_fd)(client) == fd)
        }
    }

    /// Starts recording what `client` asks.
    ///
    /// # Safety
    ///
    /// `client` must be live.
    pub unsafe fn track(&'static self, client: *mut Client, info: ClientInfo) {
        self.clients
            .borrow_mut()
            .insert(client as usize, ClientLog::new(info));
        // SAFETY: the listeners are freed when they fire, and look the recorder up, which lives
        // forever.
        unsafe {
            let created = Box::into_raw(Box::new(ClientListener {
                listener: wl_listener {
                    link: empty_list(),
                    notify: resource_created,
                },
                recorder: self,
                client,
                created: std::ptr::null_mut(),
            }));
            (self.lib.client_add_resource_created_listener)(client, created.cast());
            let gone = Box::into_raw(Box::new(ClientListener {
                listener: wl_listener {
                    link: empty_list(),
                    notify: client_destroyed,
                },
                recorder: self,
                client,
                created,
            }));
            (self.lib.client_add_destroy_listener)(client, gone.cast());
        }
    }

    /// Every app being recorded.
    pub fn clients(&self) -> Vec<*mut Client> {
        self.clients
            .borrow()
            .keys()
            .map(|&c| c as *mut Client)
            .collect()
    }

    /// Sets which configure serials of the old bento a carried-over app may acknowledge, by the
    /// object, as `(object, old serial, this bento's serial)`.
    pub fn set_translations(&self, client: *mut Client, translations: Vec<(u32, u32, u32)>) {
        let mut clients = self.clients.borrow_mut();
        let Some(log) = clients.get_mut(&(client as usize)) else {
            return;
        };
        for (object, old, new) in translations {
            log.translations.entry(object).or_default().push((old, new));
        }
    }

    /// Tells the recorder that bento took a new `selection`, from the request it's handling if
    /// that asked for it: that request's app owns it now, and no other app does.
    pub fn selection_taken(&self, selection: Selection) {
        let asked = self
            .asked_selection
            .take()
            .filter(|&(_, asked, _)| asked == selection);
        let mut clients = self.clients.borrow_mut();
        for log in clients.values_mut() {
            log.selections.remove(&selection);
        }
        if let Some((client, _, Some(source))) = asked {
            if let Some(log) = clients.get_mut(&client) {
                log.selections.insert(selection, source);
            }
        }
    }

    /// Whether `client` owns `selection` with the source `source`.
    pub fn owns(&self, client: *mut Client, selection: Selection, source: u32) -> bool {
        let clients = self.clients.borrow();
        clients
            .get(&(client as usize))
            .and_then(|log| log.selections.get(&selection))
            .is_some_and(|key| key.id == source)
    }

    /// Holds what bento announces to `client`, an app a restart replays, about objects of
    /// bento's, for it to hear once its socket takes over.
    pub fn hold_announcements(&self, client: *mut Client) {
        let mut clients = self.clients.borrow_mut();
        if let Some(log) = clients.get_mut(&(client as usize)) {
            log.held = Some(Held::default());
        }
    }

    /// Whether `client` is a replay's connection, which its app's socket hasn't taken over yet.
    pub fn is_replay(&self, client: *mut Client) -> bool {
        let clients = self.clients.borrow();
        clients
            .get(&(client as usize))
            .is_some_and(|log| log.held.is_some())
    }

    /// Stops holding announcements for `client`, and returns them, oldest first.
    pub fn take_announcements(&self, client: *mut Client) -> Vec<HeldEvent> {
        let mut clients = self.clients.borrow_mut();
        let held = clients
            .get_mut(&(client as usize))
            .and_then(|log| log.held.take());
        held.map(|held| held.events).unwrap_or_default()
    }

    /// Keeps the latest events bento sends `client`, an app it just carried over and calls `app`,
    /// to log if the app leaves soon after.
    pub fn watch(&self, client: *mut Client, app: String) {
        let mut clients = self.clients.borrow_mut();
        if let Some(log) = clients.get_mut(&(client as usize)) {
            log.watch = Some(Watch {
                app,
                since: Instant::now(),
                events: VecDeque::with_capacity(WATCHED_EVENTS),
            });
        }
    }

    /// The events kept for `client`, oldest first, if bento watches it.
    #[cfg(test)]
    pub fn watched_events(&self, client: *mut Client) -> Option<String> {
        let clients = self.clients.borrow();
        let log = clients.get(&(client as usize))?;
        log.watch.as_ref().map(Watch::events)
    }

    /// Tells the record the interface of a stand-in that a restore made, for the next restart.
    pub fn note_interface(&self, client: *mut Client, id: u32, interface: *const wl_interface) {
        let mut clients = self.clients.borrow_mut();
        if let Some(log) = clients.get_mut(&(client as usize)) {
            let key = log.key(id);
            if let Some(object) = log.objects.get_mut(&key) {
                object.interface_ptr = Some(interface);
            }
        }
    }

    pub fn info(&self, client: *mut Client) -> Option<ClientInfo> {
        self.clients
            .borrow()
            .get(&(client as usize))
            .map(|log| log.info.clone())
    }

    /// The record of `client`, for a new bento to replay.
    ///
    /// # Safety
    ///
    /// `client` must be live.
    pub unsafe fn export(&self, client: *mut Client) -> Result<(Record, Vec<OwnedFd>), String> {
        let mut clients = self.clients.borrow_mut();
        let log = clients
            .get_mut(&(client as usize))
            .ok_or_else(|| String::from("it isn't recorded"))?;
        // SAFETY: the caller vouches for the client.
        unsafe { log.export(self.lib, client) }
    }
}

unsafe extern "C" fn log(
    user_data: *mut c_void,
    direction: c_int,
    message: *const wl_protocol_logger_message,
) {
    // SAFETY: the user data is the recorder, which lives forever, and libwayland passes a valid
    // message for the duration of the call.
    unsafe {
        let recorder = &*user_data.cast::<Recorder>();
        let message = &*message;
        if message.resource.is_null() || message.message.is_null() {
            return;
        }
        let client = (recorder.lib.resource_get_client)(message.resource);
        let Ok(mut clients) = recorder.clients.try_borrow_mut() else {
            return;
        };
        let Some(log) = clients.get_mut(&(client as usize)) else {
            return;
        };
        let args = if message.arguments.is_null() || message.arguments_count <= 0 {
            &mut [][..]
        } else {
            // libwayland hands the logger the very arguments it dispatches next, which lets an
            // old serial be read as its new one.
            std::slice::from_raw_parts_mut(
                message.arguments.cast_mut(),
                message.arguments_count as usize,
            )
        };
        if direction == LOGGER_REQUEST {
            // Only good while bento handles this request.
            recorder.asked_selection.set(None);
            let interface = str_from((recorder.lib.resource_get_class)(message.resource));
            let selection = Selection::by_device(interface);
            if let (Some(selection), "set_selection") =
                (selection, str_from((*message.message).name))
            {
                let source = message.arguments.as_ref().and_then(|arg| {
                    let source = arg.o;
                    (!source.is_null())
                        .then(|| log.key((recorder.lib.resource_get_id)(source.cast())))
                });
                recorder
                    .asked_selection
                    .set(Some((client as usize, selection, source)));
            }
        }
        if direction == LOGGER_EVENT && str_from((*message.message).name) == "cancelled" {
            let interface = str_from((recorder.lib.resource_get_class)(message.resource));
            if let Some(selection) = Selection::by_source(interface) {
                let source = log.key((recorder.lib.resource_get_id)(message.resource));
                if log.selections.get(&selection) == Some(&source) {
                    log.selections.remove(&selection);
                }
            }
        }
        if direction == LOGGER_REQUEST
            && !log.translations.is_empty()
            && str_from((*message.message).name) == "ack_configure"
        {
            let object = (recorder.lib.resource_get_id)(message.resource);
            if let Some(arg) = args.first_mut() {
                if let Some(new) = log.translate(object, arg.u) {
                    arg.u = new;
                }
            }
        }
        let args = &*args;
        match direction {
            LOGGER_REQUEST => log.request(
                recorder.lib,
                message.resource,
                message.message_opcode as u16,
                &*message.message,
                args,
            ),
            LOGGER_EVENT => {
                if let Some(held) = &mut log.held {
                    held.note(
                        recorder.lib,
                        message.resource,
                        message.message_opcode as u32,
                        &*message.message,
                        args,
                    );
                }
                if let Some(watch) = &mut log.watch {
                    if watch.since.elapsed() < WATCH_FOR {
                        watch.note(recorder.lib, message.resource, &*message.message, args);
                    } else {
                        log.watch = None;
                    }
                }
                log.event(recorder.lib, message.resource, &*message.message, args)
            }
            _ => (),
        }
    }
}

unsafe extern "C" fn resource_created(listener: *mut wl_listener, data: *mut c_void) {
    // SAFETY: the listener is a ClientListener, and data the new resource.
    unsafe {
        let this = &*listener.cast::<ClientListener>();
        let recorder = &*this.recorder;
        let lib = recorder.lib;
        let resource = data;
        let id = (lib.resource_get_id)(resource);
        let interface = str_from((lib.resource_get_class)(resource));
        let version = (lib.resource_get_version)(resource) as u32;
        let Ok(mut clients) = recorder.clients.try_borrow_mut() else {
            return;
        };
        let Some(log) = clients.get_mut(&(this.client as usize)) else {
            return;
        };
        let key = log.created(id, interface, version);
        drop(clients);

        let gone = Box::into_raw(Box::new(ResourceListener {
            listener: wl_listener {
                link: empty_list(),
                notify: resource_destroyed,
            },
            recorder: this.recorder,
            client: this.client,
            key,
        }));
        (lib.resource_add_destroy_listener)(resource, gone.cast());
    }
}

unsafe extern "C" fn resource_destroyed(listener: *mut wl_listener, _data: *mut c_void) {
    // SAFETY: the listener is a ResourceListener that libwayland lets go of as it fires.
    unsafe {
        let this = Box::from_raw(listener.cast::<ResourceListener>());
        let recorder = &*this.recorder;
        let Ok(mut clients) = recorder.clients.try_borrow_mut() else {
            return;
        };
        if let Some(log) = clients.get_mut(&(this.client as usize)) {
            log.destroyed(this.key);
        }
    }
}

unsafe extern "C" fn client_destroyed(listener: *mut wl_listener, _data: *mut c_void) {
    // SAFETY: the listener is a ClientListener that libwayland lets go of as it fires. The
    // resource-created listener stays in the dying client's list, which goes with the client and
    // isn't emitted again, so it's freed here too.
    unsafe {
        let this = Box::from_raw(listener.cast::<ClientListener>());
        if !this.created.is_null() {
            // Out of the list first: libwayland unlinks the list's head as the client goes, which
            // writes into its neighbours.
            let link = &mut (*this.created).listener.link;
            (*link.prev).next = link.next;
            (*link.next).prev = link.prev;
            drop(Box::from_raw(this.created));
        }
        let recorder = &*this.recorder;
        if let Ok(mut clients) = recorder.clients.try_borrow_mut() {
            let log = clients.remove(&(this.client as usize));
            if let Some(watch) = log.and_then(|log| log.watch) {
                if watch.since.elapsed() < WATCH_FOR {
                    warn!(
                        "{} left {:.1}s after the restart carried it over. The last events bento \
                         sent it, oldest first:{}",
                        watch.app,
                        watch.since.elapsed().as_secs_f32(),
                        watch.events()
                    );
                }
            }
        }
    }
}
