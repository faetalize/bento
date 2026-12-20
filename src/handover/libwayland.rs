//! The parts of libwayland-server that carrying apps through a restart needs and wayland-backend
//! doesn't expose: its protocol logger, its listeners for objects coming and going, and its
//! objects' insides.
//!
//! wayland-sys has already loaded libwayland-server by the time bento uses any of this, so the
//! functions are looked up in that copy with dlsym. The types are libwayland's own, from its
//! public headers.

#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_int, c_void, CStr};
use std::sync::OnceLock;

/// `struct wl_display`, `struct wl_client`, `struct wl_resource`, `struct wl_event_loop`.
pub type Display = c_void;
pub type Client = c_void;
pub type Resource = c_void;
pub type EventLoop = c_void;

#[repr(C)]
pub struct wl_list {
    pub prev: *mut wl_list,
    pub next: *mut wl_list,
}

pub type NotifyFn = unsafe extern "C" fn(listener: *mut wl_listener, data: *mut c_void);

#[repr(C)]
pub struct wl_listener {
    pub link: wl_list,
    pub notify: NotifyFn,
}

#[repr(C)]
pub struct wl_message {
    pub name: *const c_char,
    pub signature: *const c_char,
    pub types: *const *const wl_interface,
}

#[repr(C)]
pub struct wl_interface {
    pub name: *const c_char,
    pub version: c_int,
    pub method_count: c_int,
    pub methods: *const wl_message,
    pub event_count: c_int,
    pub events: *const wl_message,
}

#[repr(C)]
pub struct wl_array {
    pub size: usize,
    pub alloc: usize,
    pub data: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union wl_argument {
    pub i: i32,
    pub u: u32,
    pub f: i32,
    pub s: *const c_char,
    /// A `struct wl_object`, which is where a `struct wl_resource` starts.
    pub o: *mut c_void,
    pub n: u32,
    pub a: *mut wl_array,
    pub h: i32,
}

#[repr(C)]
pub struct wl_protocol_logger_message {
    pub resource: *mut Resource,
    pub message_opcode: c_int,
    pub message: *const wl_message,
    pub arguments_count: c_int,
    pub arguments: *const wl_argument,
}

pub const LOGGER_REQUEST: c_int = 0;
pub const LOGGER_EVENT: c_int = 1;

pub const ITERATOR_CONTINUE: c_int = 1;

/// The first id of the objects that the compositor makes for a client.
pub const SERVER_ID_START: u32 = 0xff00_0000;

pub type LoggerFn = unsafe extern "C" fn(
    user_data: *mut c_void,
    direction: c_int,
    message: *const wl_protocol_logger_message,
);
pub type DispatcherFn = unsafe extern "C" fn(
    user_data: *const c_void,
    target: *mut c_void,
    opcode: u32,
    message: *const wl_message,
    args: *mut wl_argument,
) -> c_int;
pub type IteratorFn =
    unsafe extern "C" fn(resource: *mut Resource, user_data: *mut c_void) -> c_int;

macro_rules! functions {
    ($($field:ident: $symbol:literal fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        pub struct Lib {
            $(pub $field: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
        }

        impl Lib {
            fn load() -> Option<Self> {
                // SAFETY: these are libwayland-server's, with the signatures its headers declare.
                unsafe {
                    let handle = open()?;
                    Some(Self {
                        $($field: std::mem::transmute::<
                            *mut c_void,
                            unsafe extern "C" fn($($arg),*) $(-> $ret)?,
                        >(symbol(handle, $symbol)?),)*
                    })
                }
            }
        }
    };
}

functions! {
    display_add_protocol_logger: c"wl_display_add_protocol_logger"
        fn(*mut Display, LoggerFn, *mut c_void) -> *mut c_void;
    display_get_event_loop: c"wl_display_get_event_loop" fn(*mut Display) -> *mut EventLoop;
    display_get_client_list: c"wl_display_get_client_list" fn(*mut Display) -> *mut wl_list;
    event_loop_get_fd: c"wl_event_loop_get_fd" fn(*mut EventLoop) -> c_int;
    client_from_link: c"wl_client_from_link" fn(*mut wl_list) -> *mut Client;
    client_get_fd: c"wl_client_get_fd" fn(*mut Client) -> c_int;
    client_flush: c"wl_client_flush" fn(*mut Client);
    client_add_destroy_listener: c"wl_client_add_destroy_listener"
        fn(*mut Client, *mut wl_listener);
    client_add_resource_created_listener: c"wl_client_add_resource_created_listener"
        fn(*mut Client, *mut wl_listener);
    client_for_each_resource: c"wl_client_for_each_resource"
        fn(*mut Client, IteratorFn, *mut c_void);
    client_get_object: c"wl_client_get_object" fn(*mut Client, u32) -> *mut Resource;
    resource_create: c"wl_resource_create"
        fn(*mut Client, *const wl_interface, c_int, u32) -> *mut Resource;
    resource_destroy: c"wl_resource_destroy" fn(*mut Resource);
    resource_set_dispatcher: c"wl_resource_set_dispatcher"
        fn(*mut Resource, DispatcherFn, *const c_void, *mut c_void, Option<unsafe extern "C" fn(*mut Resource)>);
    resource_post_event_array: c"wl_resource_post_event_array"
        fn(*mut Resource, u32, *mut wl_argument);
    resource_add_destroy_listener: c"wl_resource_add_destroy_listener"
        fn(*mut Resource, *mut wl_listener);
    resource_get_id: c"wl_resource_get_id" fn(*mut Resource) -> u32;
    resource_get_class: c"wl_resource_get_class" fn(*mut Resource) -> *const c_char;
    resource_get_version: c"wl_resource_get_version" fn(*mut Resource) -> c_int;
    resource_get_client: c"wl_resource_get_client" fn(*mut Resource) -> *mut Client;
}

/// The copy of libwayland-server that wayland-sys loaded.
unsafe fn open() -> Option<*mut c_void> {
    for name in [c"libwayland-server.so.0", c"libwayland-server.so"] {
        // SAFETY: dlopen with a nul-terminated name.
        let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_NOLOAD) };
        if !handle.is_null() {
            return Some(handle);
        }
    }
    None
}

unsafe fn symbol(handle: *mut c_void, name: &CStr) -> Option<*mut c_void> {
    // SAFETY: dlsym with a handle from dlopen and a nul-terminated name.
    let symbol = unsafe { libc::dlsym(handle, name.as_ptr()) };
    if symbol.is_null() {
        warn!("libwayland-server has no {name:?}: apps won't survive a restart");
        return None;
    }
    Some(symbol)
}

/// libwayland-server's functions, or `None` when it isn't loaded or is too old.
pub fn lib() -> Option<&'static Lib> {
    static LIB: OnceLock<Option<Lib>> = OnceLock::new();
    LIB.get_or_init(Lib::load).as_ref()
}

/// A C string from libwayland, which lives as long as its interface or message.
///
/// # Safety
///
/// `ptr` must be null or point to a nul-terminated string.
pub unsafe fn str_from<'a>(ptr: *const c_char) -> &'a str {
    if ptr.is_null() {
        return "";
    }
    // SAFETY: the caller vouches for the string.
    unsafe { CStr::from_ptr(ptr) }.to_str().unwrap_or("")
}

/// Every client of `display`.
///
/// # Safety
///
/// `display` must be a live `wl_display`.
pub unsafe fn clients(lib: &Lib, display: *mut Display) -> Vec<*mut Client> {
    let mut clients = Vec::new();
    // SAFETY: walks libwayland's client list, which nothing changes meanwhile.
    unsafe {
        let head = (lib.display_get_client_list)(display);
        let mut link = (*head).next;
        while link != head {
            clients.push((lib.client_from_link)(link));
            link = (*link).next;
        }
    }
    clients
}

/// Every live object of `client`.
///
/// # Safety
///
/// `client` must be a live `wl_client`.
pub unsafe fn resources(lib: &Lib, client: *mut Client) -> Vec<*mut Resource> {
    unsafe extern "C" fn collect(resource: *mut Resource, data: *mut c_void) -> c_int {
        // SAFETY: data is the Vec below.
        unsafe { (*data.cast::<Vec<*mut Resource>>()).push(resource) };
        ITERATOR_CONTINUE
    }
    let mut resources: Vec<*mut Resource> = Vec::new();
    // SAFETY: the iterator only pushes into the Vec, which outlives the call.
    unsafe {
        (lib.client_for_each_resource)(client, collect, (&raw mut resources).cast());
    }
    resources
}
