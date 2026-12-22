//! The clipboard's history: what was copied, newest first, and copying one of them again, through
//! the compositor's `ext-data-control-v1`.
//!
//! The history is kept only while the session lasts: text in memory, and pictures as files in
//! the runtime directory, which goes at logout. What's copied is often a password or a token,
//! so none of it is written to the disk, and what a password manager marks as secret isn't kept
//! at all.
//!
//! Files copied are kept as the list of them, in each of the kinds the app offered it, to be
//! pasted as files again, not as the text of their addresses. A sandboxed app, like a Flatpak,
//! can't open them by their addresses: it gets them through the document portal, by a key the
//! portal makes for them. The keys some apps offer with their files are for one paste, so they
//! aren't kept; each paste of files from here asks the portal for a key of its own.
//!
//! When the app that copied something goes, the clipboard would empty; this offers the newest
//! thing kept in its place, so what was copied can still be pasted.
//!
//! When bento restarts in place, the session goes on but this program starts over. bento asks it
//! to hand over first: it leaves the history in the runtime directory, which is in memory, for
//! the user alone to read, and the next one takes it from there as it starts.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::Write as _;
use std::os::fd::{AsFd as _, AsRawFd as _, OwnedFd};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};

use gio::prelude::*;
use serde_json::{json, Value};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{event_created_child, Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_device_v1::{
    self, ExtDataControlDeviceV1,
};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_manager_v1::{
    self, ExtDataControlManagerV1,
};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_offer_v1::{
    self, ExtDataControlOfferV1,
};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_source_v1::{
    self, ExtDataControlSourceV1,
};

/// How many things are kept.
const KEEP: usize = 50;
/// The most text kept from one copy, in bytes; a larger copy isn't kept.
const MAX_TEXT: usize = 1 << 20;
/// The largest picture kept, in bytes.
const MAX_IMAGE: usize = 32 << 20;
/// How much of a text the shell is told, to show and search.
const PREVIEW: usize = 2000;
/// What password managers offer alongside a secret they copy (KDE's convention, which KeePassXC
/// follows too).
const SECRET: &str = "x-kde-passwordManagerHint";
/// What this offers alongside what it copies, to know its own copies when they come back.
const OWN: &str = "application/x-bento-clipboard";
/// How long the clipboard stays empty before the newest thing kept is offered in its place.
const REFILL: std::time::Duration = std::time::Duration::from_millis(250);
/// The kinds of text taken, best first.
const TEXT: &[&str] = &[
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "TEXT",
    "STRING",
];
/// The kinds of picture taken, best first: those the shell can show.
const IMAGE: &[&str] = &["image/png", "image/jpeg", "image/webp"];
/// The list of files copied, as addresses.
const URI_LIST: &str = "text/uri-list";
/// How GNOME's file managers and KDE's say whether files were copied or cut, the first as
/// `copy` or `cut` and the files' addresses, a line each, and the second as `0` or `1`.
const GNOME_FILES: &str = "x-special/gnome-copied-files";
const KDE_CUT: &str = "application/x-kde-cutselection";
/// The kinds kept for files copied, with the kinds of text offered with them.
const FILES: &[&str] = &[GNOME_FILES, KDE_CUT, URI_LIST];
/// The kinds that give files as a key to the document portal, for sandboxed apps: GTK's, and the
/// name it had first.
const PORTAL: &[&str] = &[
    "application/vnd.portal.filetransfer",
    "application/vnd.portal.files",
];
const DOCUMENTS: &str = "org.freedesktop.portal.Documents";

/// Something copied.
#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    Text(Arc<str>),
    Image {
        mime: String,
        bytes: Arc<[u8]>,
        /// Where it's written, for the shell to show.
        path: PathBuf,
    },
    /// Files, as their addresses, and as each kind the app offered them as.
    Files {
        uris: Vec<String>,
        kinds: Vec<(&'static str, Arc<[u8]>)>,
    },
}

impl Content {
    /// The kinds it's offered as.
    fn mimes(&self) -> Vec<&str> {
        match self {
            Content::Text(_) => TEXT.to_vec(),
            Content::Image { mime, .. } => vec![mime.as_str()],
            Content::Files { kinds, .. } => kinds.iter().map(|(mime, _)| *mime).collect(),
        }
    }

    /// What it is as the kind `mime`, one of its own.
    fn bytes(&self, mime: &str) -> Arc<[u8]> {
        match self {
            Content::Text(text) => Arc::from(text.as_bytes()),
            Content::Image { bytes, .. } => bytes.clone(),
            Content::Files { kinds, .. } => kinds
                .iter()
                .find(|(kind, _)| *kind == mime)
                .map_or_else(|| Arc::from(&[][..]), |(_, bytes)| bytes.clone()),
        }
    }

    /// The files on this computer it is, if it's files and they all are.
    fn paths(&self) -> Option<Vec<PathBuf>> {
        let Content::Files { uris, .. } = self else {
            return None;
        };
        uris.iter()
            .map(|uri| gio::File::for_uri(uri).path())
            .collect()
    }

    /// Whether `other` is the same thing copied again.
    fn same(&self, other: &Content) -> bool {
        match (self, other) {
            (Content::Text(a), Content::Text(b)) => a == b,
            (Content::Image { bytes: a, .. }, Content::Image { bytes: b, .. }) => a == b,
            (Content::Files { uris: a, .. }, Content::Files { uris: b, .. }) => a == b,
            _ => false,
        }
    }
}

/// A thing in the history.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: u64,
    pub content: Content,
}

impl Entry {
    /// The start of its text, for the shell.
    pub fn preview(&self) -> Option<String> {
        match &self.content {
            Content::Text(text) => Some(text.chars().take(PREVIEW).collect()),
            Content::Image { .. } | Content::Files { .. } => None,
        }
    }
}

/// A file copied, as the shell shows it.
pub struct Shown {
    pub name: String,
    /// The icon of its kind.
    pub icon: String,
    /// What it looks like, if that's known: its thumbnail, or the picture itself.
    pub picture: Option<PathBuf>,
}

impl Entry {
    /// The files it is, as the shell shows them.
    pub fn files(&self) -> Vec<Shown> {
        match &self.content {
            Content::Files { uris, .. } => uris.iter().map(|uri| shown(uri)).collect(),
            _ => Vec::new(),
        }
    }
}

/// The file at `uri`, as the shell shows it. Its thumbnail is the one file managers made, in
/// the freedesktop thumbnail cache, named for its address; without one, a picture the shell can
/// show is shown itself.
fn shown(uri: &str) -> Shown {
    let file = gio::File::for_uri(uri);
    let path = file.path();
    let name = file.basename().map_or_else(
        || uri.to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    let folder = path.as_ref().is_some_and(|path| path.is_dir());
    let (kind, _) = gio::content_type_guess(Some(name.as_str()), None);
    let icon = if folder {
        String::from("folder")
    } else {
        gio::content_type_get_generic_icon_name(&kind)
            .map_or_else(|| String::from("text-x-generic"), String::from)
    };
    let thumbnail =
        glib::compute_checksum_for_string(glib::ChecksumType::Md5, uri).and_then(|sum| {
            let cache = glib::user_cache_dir().join("thumbnails");
            ["large", "x-large", "xx-large", "normal"]
                .iter()
                .map(|size| cache.join(size).join(format!("{sum}.png")))
                .find(|thumbnail| thumbnail.is_file())
        });
    let small_enough = |path: &PathBuf| {
        std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() as usize <= MAX_IMAGE)
    };
    let picture = thumbnail.or_else(|| {
        let mime = gio::content_type_get_mime_type(&kind)?;
        path.filter(|path| IMAGE.contains(&mime.as_str()) && small_enough(path))
    });
    Shown {
        name,
        icon,
        picture,
    }
}

/// Which of the kinds an offer has to read, or `None` to leave it.
fn pick(mimes: &[String]) -> Option<Vec<&'static str>> {
    let has = |kind: &str| mimes.iter().any(|mime| mime == kind);
    if has(SECRET) || has(OWN) {
        return None;
    }
    // Files are read as each kind that says what they are, and their text, in the app's order:
    // which they are is only known once the list of them is read.
    if has(URI_LIST) {
        let mut kinds: Vec<&'static str> = Vec::new();
        for mime in mimes {
            let ours = FILES.iter().chain(TEXT).find(|kind| *kind == mime);
            if let Some(kind) = ours.filter(|kind| !kinds.contains(kind)) {
                kinds.push(kind);
            }
        }
        return Some(kinds);
    }
    let text = TEXT.iter().find(|kind| has(kind));
    text.or_else(|| IMAGE.iter().find(|kind| has(kind)))
        .map(|kind| vec![*kind])
}

/// The addresses in a `text/uri-list`, if they're all files: a link from a browser is text.
fn files(list: &[u8]) -> Option<Vec<String>> {
    let list = std::str::from_utf8(list).ok()?;
    let uris: Vec<String> = list
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(String::from)
        .collect();
    let all_files = !uris.is_empty() && uris.iter().all(|uri| uri.starts_with("file://"));
    all_files.then_some(uris)
}

/// What was copied, as the kinds `pick` chose with their bytes, if it's kept.
fn content(
    read: Vec<(&'static str, Vec<u8>)>,
    path: impl FnOnce(&str) -> PathBuf,
) -> Option<Content> {
    let uris = read
        .iter()
        .find(|(mime, _)| *mime == URI_LIST)
        .and_then(|(_, list)| files(list));
    if let Some(uris) = uris {
        let kinds = read
            .into_iter()
            .map(|(mime, bytes)| (mime, Arc::from(as_copied(mime, bytes))))
            .collect();
        return Some(Content::Files { uris, kinds });
    }
    // Otherwise it's the best of what's read: its text, or a picture.
    let (mime, bytes) = read
        .into_iter()
        .find(|(mime, _)| TEXT.contains(mime) || IMAGE.contains(mime))?;
    if TEXT.contains(&mime) {
        let text = String::from_utf8(bytes).ok()?;
        // Only whitespace isn't worth keeping.
        if text.trim().is_empty() || text.len() > MAX_TEXT {
            return None;
        }
        return Some(Content::Text(Arc::from(text)));
    }
    if bytes.is_empty() || bytes.len() > MAX_IMAGE {
        return None;
    }
    let extension = mime.strip_prefix("image/")?;
    Some(Content::Image {
        mime: mime.to_owned(),
        bytes: Arc::from(bytes),
        path: path(extension),
    })
}

/// Files cut, as copied: the first paste moved them, so pasting them again can only copy them.
fn as_copied(mime: &str, bytes: Vec<u8>) -> Vec<u8> {
    match mime {
        GNOME_FILES if bytes.starts_with(b"cut\n") || bytes == b"cut" => {
            [&b"copy"[..], &bytes[3..]].concat()
        }
        KDE_CUT if bytes == b"1" => b"0".to_vec(),
        _ => bytes,
    }
}

/// The history, newest first: `content` goes in front, or moves there if it's in it. Gives the
/// entries that fell out of it.
fn add(entries: &mut VecDeque<Entry>, id: u64, content: Content) -> Vec<Entry> {
    let mut gone = Vec::new();
    let entry = match entries
        .iter()
        .position(|entry| entry.content.same(&content))
    {
        Some(at) => {
            let old = entries.remove(at).unwrap();
            // The one copied again keeps its own file, and the new file goes.
            if old.content != content {
                gone.push(Entry { id, content });
            }
            old
        }
        None => Entry { id, content },
    };
    entries.push_front(entry);
    while entries.len() > KEEP {
        gone.extend(entries.pop_back());
    }
    gone
}

/// The file a history is handed over in, in the directory of its pictures.
const HANDED_OVER: &str = "clipboard-history.json";

/// A history on its way from one run to the next.
#[derive(Debug, Default, PartialEq)]
struct History {
    entries: VecDeque<Entry>,
    next: u64,
    /// Goes on from the last run's, as pictures are named by it.
    generation: u64,
}

impl History {
    fn to_json(&self) -> Value {
        let entries: Vec<Value> = self
            .entries
            .iter()
            .map(|entry| match &entry.content {
                Content::Text(text) => json!({ "id": entry.id, "text": &**text }),
                // Its bytes are in its file.
                Content::Image { mime, path, .. } => json!({
                    "id": entry.id, "image": path.file_name().map(|name| name.to_string_lossy()),
                    "mime": mime,
                }),
                Content::Files { uris, kinds } => {
                    let kinds: Vec<Value> = kinds
                        .iter()
                        .map(|(mime, bytes)| json!([mime, &**bytes]))
                        .collect();
                    json!({ "id": entry.id, "uris": uris, "kinds": kinds })
                }
            })
            .collect();
        json!({ "entries": entries, "next": self.next, "generation": self.generation })
    }

    /// What `value` says, without the entries it can't make sense of or whose picture is gone.
    fn from_json(value: &Value, dir: &Path) -> Self {
        let entry = |value: &Value| -> Option<Entry> {
            let id = value["id"].as_u64()?;
            let content = if let Some(text) = value["text"].as_str() {
                Content::Text(Arc::from(text))
            } else if let Some(name) = value["image"].as_str() {
                let path = dir.join(Path::new(name).file_name()?);
                Content::Image {
                    mime: value["mime"].as_str()?.to_owned(),
                    bytes: Arc::from(std::fs::read(&path).ok()?),
                    path,
                }
            } else {
                let uris = value["uris"].as_array()?;
                let kinds = value["kinds"].as_array()?.iter().map(|kind| {
                    let mime = FILES.iter().chain(TEXT).find(|mime| kind[0] == **mime)?;
                    let bytes = kind[1].as_array()?.iter();
                    let bytes: Option<Vec<u8>> = bytes
                        .map(|byte| u8::try_from(byte.as_u64()?).ok())
                        .collect();
                    Some((*mime, Arc::from(bytes?)))
                });
                Content::Files {
                    uris: uris
                        .iter()
                        .map(|uri| uri.as_str().map(String::from))
                        .collect::<Option<_>>()?,
                    kinds: kinds.collect::<Option<_>>()?,
                }
            };
            Some(Entry { id, content })
        };
        let entries = value["entries"].as_array().into_iter().flatten();
        Self {
            entries: entries.filter_map(entry).collect(),
            next: value["next"].as_u64().unwrap_or(0),
            generation: value["generation"].as_u64().unwrap_or(0),
        }
    }

    /// Leaves it in `dir` for the next run, for the user alone to read.
    fn leave(&self, dir: &Path) -> std::io::Result<()> {
        let path = dir.join(HANDED_OVER);
        let _ = std::fs::remove_file(&path);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        file.write_all(self.to_json().to_string().as_bytes())
    }

    /// Takes what an earlier run left in `dir`, if it did, along with its pictures. Any other
    /// pictures there aren't in a history anymore, and go.
    fn take(dir: &Path) -> Self {
        let history = std::fs::read(dir.join(HANDED_OVER))
            .ok()
            .and_then(|json| serde_json::from_slice(&json).ok())
            .map(|value| Self::from_json(&value, dir))
            .unwrap_or_default();
        let kept = |file: &Path| {
            history
                .entries
                .iter()
                .any(|entry| matches!(&entry.content, Content::Image { path, .. } if path == file))
        };
        for file in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let ours = file.file_name().to_string_lossy().starts_with("clipboard-");
            if ours && !kept(&file.path()) {
                let _ = std::fs::remove_file(file.path());
            }
        }
        history
    }
}

struct State {
    seat: Option<WlSeat>,
    manager: Option<ExtDataControlManagerV1>,
    device: Option<ExtDataControlDeviceV1>,
    /// What this offers as the clipboard, while it does.
    source: Option<ExtDataControlSourceV1>,
    entries: VecDeque<Entry>,
    next: u64,
    /// Goes up with each new clipboard, so that a read another one overtook is dropped.
    generation: u64,
    service: Weak<ClipboardService>,
    dir: PathBuf,
    /// Whether the document portal is there, to give files to sandboxed apps.
    portal: bool,
}

struct Inner {
    connection: Connection,
    queue: EventQueue<State>,
    qh: QueueHandle<State>,
    state: State,
}

pub struct ClipboardService {
    inner: RefCell<Option<Inner>>,
    on_change: OnChange,
}

/// What hears whether there's a clipboard, and the history, when they change.
type OnChange = Box<dyn Fn(bool, &VecDeque<Entry>)>;

impl ClipboardService {
    /// Starts watching the clipboard, with pictures written to `dir`. `on_change` hears whether
    /// there's a clipboard to watch, and the history.
    pub fn start(dir: PathBuf, on_change: impl Fn(bool, &VecDeque<Entry>) + 'static) -> Rc<Self> {
        let this = Rc::new(Self {
            inner: RefCell::new(None),
            on_change: Box::new(on_change),
        });
        let history = History::take(&dir);
        match Self::connect(&this, dir, history) {
            Ok(inner) => {
                let fd = inner.connection.backend().poll_fd().as_raw_fd();
                *this.inner.borrow_mut() = Some(inner);
                let weak = Rc::downgrade(&this);
                glib_unix::unix_fd_add_local(fd, glib::IOCondition::IN, move |_, _| {
                    match weak.upgrade() {
                        Some(this) if this.pump() => glib::ControlFlow::Continue,
                        _ => glib::ControlFlow::Break,
                    }
                });
                // What a restart left the clipboard without, like a screenshot, comes back.
                this.with(|state, _| {
                    if !state.entries.is_empty() {
                        state.refill_soon();
                    }
                });
                this.pump();
                this.changed();
                let weak = Rc::downgrade(&this);
                glib::spawn_future_local(async move {
                    let there = portal_is_there().await;
                    if let Some(this) = weak.upgrade() {
                        this.with(|state, _| state.portal = there);
                    }
                });
            }
            Err(err) => {
                eprintln!("bento-services: no clipboard: {err}");
                (this.on_change)(false, &VecDeque::new());
            }
        }
        this
    }

    fn connect(this: &Rc<Self>, dir: PathBuf, history: History) -> Result<Inner, String> {
        let connection = Connection::connect_to_env().map_err(|err| err.to_string())?;
        let (globals, queue) =
            registry_queue_init::<State>(&connection).map_err(|err| err.to_string())?;
        let qh = queue.handle();
        let manager: ExtDataControlManagerV1 = globals
            .bind(&qh, 1..=1, ())
            .map_err(|err| err.to_string())?;
        let seat: WlSeat = globals
            .bind(&qh, 1..=1, ())
            .map_err(|err| err.to_string())?;
        let device = manager.get_data_device(&seat, &qh, ());
        let state = State {
            seat: Some(seat),
            manager: Some(manager),
            device: Some(device),
            source: None,
            entries: history.entries,
            next: history.next.max(1),
            generation: history.generation,
            service: Rc::downgrade(this),
            dir,
            portal: false,
        };
        Ok(Inner {
            connection,
            queue,
            qh,
            state,
        })
    }

    /// Reads and handles what the compositor said. Gives whether the connection's still there.
    fn pump(&self) -> bool {
        let mut inner = self.inner.borrow_mut();
        let Some(Inner {
            connection,
            queue,
            state,
            ..
        }) = inner.as_mut()
        else {
            return false;
        };
        if let Some(guard) = queue.prepare_read() {
            if let Err(err) = guard.read() {
                let would_block = matches!(
                    &err,
                    wayland_client::backend::WaylandError::Io(io)
                        if io.kind() == std::io::ErrorKind::WouldBlock
                );
                if !would_block {
                    eprintln!("bento-services: the clipboard's connection went: {err}");
                    *inner = None;
                    return false;
                }
            }
        }
        let alive = queue.dispatch_pending(state).is_ok();
        let _ = connection.flush();
        alive
    }

    fn with(&self, f: impl FnOnce(&mut State, &QueueHandle<State>)) {
        let mut inner = self.inner.borrow_mut();
        if let Some(inner) = inner.as_mut() {
            f(&mut inner.state, &inner.qh);
            let _ = inner.connection.flush();
        }
    }

    fn changed(&self) {
        if let Some(inner) = self.inner.borrow().as_ref() {
            (self.on_change)(true, &inner.state.entries);
        }
    }

    /// Puts the thing `id` on the clipboard, and in front of the history.
    pub fn copy(&self, id: u64) {
        self.with(|state, qh| state.copy(qh, id));
        self.changed();
    }

    /// Takes the thing `id` out of the history.
    pub fn delete(&self, id: u64) {
        self.with(|state, _| {
            if let Some(at) = state.entries.iter().position(|entry| entry.id == id) {
                let gone = state.entries.remove(at);
                forget(gone);
            }
        });
        self.changed();
    }

    /// Empties the history, and the clipboard if it has one of its things.
    pub fn clear(&self) {
        self.with(|state, _| {
            for entry in state.entries.drain(..) {
                forget(Some(entry));
            }
            if let (Some(source), Some(device)) = (state.source.take(), &state.device) {
                device.set_selection(None);
                source.destroy();
            }
        });
        self.changed();
    }

    /// Leaves the history for the next run, as bento restarts.
    pub fn hand_over(&self) {
        self.with(|state, _| {
            let history = History {
                entries: std::mem::take(&mut state.entries),
                next: state.next,
                generation: state.generation,
            };
            if let Err(err) = history.leave(&state.dir) {
                eprintln!("bento-services: the clipboard's history is lost: {err}");
            }
        });
    }

    /// What was copied, read, unless another copy came meanwhile.
    fn took(&self, generation: u64, content: Content) {
        let mut kept = false;
        self.with(|state, _| {
            if state.generation != generation {
                return;
            }
            if let Content::Image { path, bytes, .. } = &content {
                if std::fs::write(path, bytes).is_err() {
                    return;
                }
            }
            let id = state.next;
            state.next += 1;
            for gone in add(&mut state.entries, id, content) {
                forget(Some(gone));
            }
            kept = true;
        });
        if kept {
            self.changed();
        }
    }
}

/// Lets an entry go, with its picture's file.
fn forget(entry: Option<Entry>) {
    if let Some(Entry {
        content: Content::Image { path, .. },
        ..
    }) = entry
    {
        let _ = std::fs::remove_file(path);
    }
}

impl State {
    fn copy(&mut self, qh: &QueueHandle<State>, id: u64) {
        let (Some(manager), Some(device)) = (&self.manager, &self.device) else {
            return;
        };
        let Some(at) = self.entries.iter().position(|entry| entry.id == id) else {
            return;
        };
        let entry = self.entries.remove(at).unwrap();
        let source = manager.create_data_source(qh, entry.content.clone());
        for mime in offers(&entry.content, self.portal) {
            source.offer(mime.to_owned());
        }
        source.offer(OWN.to_owned());
        device.set_selection(Some(&source));
        if let Some(old) = self.source.replace(source) {
            old.destroy();
        }
        self.entries.push_front(entry);
    }

    /// Offers the newest thing kept, a moment after the clipboard emptied, if it's still empty:
    /// what the app that went had copied is still here to paste.
    ///
    /// It waits because the clipboard also empties for a moment when an app throws its last copy
    /// away just before making the next one, as some apps do. Offering right away would land
    /// after the app's new copy and replace it with the old one.
    fn refill_soon(&self) {
        let generation = self.generation;
        let service = self.service.clone();
        glib::timeout_add_local_once(REFILL, move || {
            let Some(service) = service.upgrade() else {
                return;
            };
            service.with(|state, qh| {
                if state.generation != generation || state.source.is_some() {
                    return;
                }
                if let Some(id) = state.entries.front().map(|entry| entry.id) {
                    state.copy(qh, id);
                }
            });
            service.changed();
        });
    }

    /// The clipboard is `offer` now, or empty.
    fn selection(&mut self, conn: &Connection, offer: Option<ExtDataControlOfferV1>) {
        self.generation += 1;
        let Some(offer) = offer else {
            if self.source.is_none() && !self.entries.is_empty() {
                self.refill_soon();
            }
            return;
        };
        let mimes = offer
            .data::<Mutex<Vec<String>>>()
            .map(|mimes| mimes.lock().unwrap().clone())
            .unwrap_or_default();
        if mimes.iter().all(|mime| mime != OWN) {
            // Another app has the clipboard now, so this doesn't.
            if let Some(source) = self.source.take() {
                source.destroy();
            }
        }
        let Some(wanted) = pick(&mimes) else {
            offer.destroy();
            return;
        };
        let mut readers = Vec::new();
        for mime in wanted {
            let Ok((reader, writer)) = std::io::pipe() else {
                offer.destroy();
                return;
            };
            offer.receive(mime.to_owned(), writer.as_fd());
            readers.push((mime, reader));
        }
        offer.destroy();
        let _ = conn.flush();

        let generation = self.generation;
        let service = self.service.clone();
        let path = self.dir.join(format!("clipboard-{generation}"));
        glib::spawn_future_local(async move {
            // Read in the order they were asked for, as the app is likely to write them.
            let mut read_all = Vec::new();
            for (mime, reader) in readers {
                let limit = if IMAGE.contains(&mime) {
                    MAX_IMAGE
                } else {
                    MAX_TEXT
                };
                let Some(bytes) = read(OwnedFd::from(reader), limit).await else {
                    return;
                };
                read_all.push((mime, bytes));
            }
            let content = content(read_all, |extension| path.with_extension(extension));
            if let (Some(service), Some(content)) = (service.upgrade(), content) {
                service.took(generation, content);
            }
        });
    }
}

/// The kinds `content` is offered as: its own, and for files on this computer, with the portal
/// there, as keys to it, after the rest, as apps offer them, since an app outside a sandbox takes
/// what it finds first.
fn offers(content: &Content, portal: bool) -> Vec<&str> {
    let mut mimes = content.mimes();
    if portal && content.paths().is_some() {
        mimes.extend(PORTAL);
    }
    mimes
}

/// Whether the document portal is on the session bus, or starts when it's called.
async fn portal_is_there() -> bool {
    let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else {
        return false;
    };
    for list in ["ListNames", "ListActivatableNames"] {
        let names = bus
            .call_future(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                list,
                None,
                Some(glib::VariantTy::new("(as)").unwrap()),
                gio::DBusCallFlags::NONE,
                5000,
            )
            .await;
        let has = names
            .ok()
            .and_then(|names| names.get::<(Vec<String>,)>())
            .is_some_and(|(names,)| names.iter().any(|name| name == DOCUMENTS));
        if has {
            return true;
        }
    }
    false
}

thread_local! {
    /// The connection to the session bus keys are asked for on. The portal forgets the keys a
    /// connection asked for once it closes, and the session bus's closes when nothing holds it,
    /// so this holds it while the history is there to paste from.
    static PORTAL_BUS: RefCell<Option<gio::DBusConnection>> = const { RefCell::new(None) };
}

async fn portal_bus() -> Option<gio::DBusConnection> {
    if let Some(bus) = PORTAL_BUS.with_borrow(Clone::clone) {
        return Some(bus);
    }
    let bus = gio::bus_get_future(gio::BusType::Session).await.ok()?;
    PORTAL_BUS.set(Some(bus.clone()));
    Some(bus)
}

/// A key the document portal gives `paths` by, to a sandboxed app, as GTK makes one: for one
/// paste, after which the portal forgets it. The files are only read through it: an app given
/// a copy of them has no need to change the originals.
async fn portal_key(paths: &[PathBuf]) -> Option<String> {
    use std::os::unix::fs::OpenOptionsExt as _;

    const PATH: &str = "/org/freedesktop/portal/documents";
    const TRANSFER: &str = "org.freedesktop.portal.FileTransfer";
    let bus = portal_bus().await?;
    let options = glib::VariantDict::new(None);
    options.insert("writable", false);
    options.insert("autostop", true);
    let reply = bus
        .call_future(
            Some(DOCUMENTS),
            PATH,
            TRANSFER,
            "StartTransfer",
            Some(&glib::Variant::tuple_from_iter([options.end()])),
            Some(glib::VariantTy::new("(s)").unwrap()),
            gio::DBusCallFlags::NONE,
            5000,
        )
        .await
        .ok()?;
    let (key,) = reply.get::<(String,)>()?;
    // The portal is given the files as they are now, opened only to point at them, as GTK does.
    let files = paths
        .iter()
        .map(|path| {
            std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_PATH | libc::O_CLOEXEC)
                .open(path)
        })
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let handles: Vec<glib::variant::Handle> =
        (0..files.len() as i32).map(glib::variant::Handle).collect();
    let fds = gio::UnixFDList::from_array(files);
    let added = bus
        .call_with_unix_fd_list_future(
            Some(DOCUMENTS),
            PATH,
            TRANSFER,
            "AddFiles",
            Some(&glib::Variant::tuple_from_iter([
                key.to_variant(),
                handles.to_variant(),
                glib::VariantDict::new(None).end(),
            ])),
            None,
            gio::DBusCallFlags::NONE,
            5000,
            Some(&fds),
        )
        .await;
    added.is_ok().then_some(key)
}

/// Reads all of `fd`, or nothing if it's more than `limit` bytes.
async fn read(fd: OwnedFd, limit: usize) -> Option<Vec<u8>> {
    let stream = gio_unix::InputStream::take_fd(fd);
    let mut bytes = Vec::new();
    loop {
        let chunk = stream
            .read_bytes_future(1 << 16, glib::Priority::DEFAULT)
            .await
            .ok()?;
        if chunk.is_empty() {
            return Some(bytes);
        }
        bytes.extend_from_slice(&chunk);
        if bytes.len() > limit {
            return None;
        }
    }
}

/// Writes `bytes` to `fd` away from the main loop, since the app pasting reads at its own pace.
fn write(fd: OwnedFd, bytes: Arc<[u8]>) {
    std::thread::spawn(move || {
        let _ = std::fs::File::from(fd).write_all(&bytes);
    });
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtDataControlManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ExtDataControlManagerV1,
        _: ext_data_control_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtDataControlDeviceV1, ()> for State {
    fn event(
        state: &mut Self,
        device: &ExtDataControlDeviceV1,
        event: ext_data_control_device_v1::Event,
        _: &(),
        conn: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_device_v1::Event::Selection { id } => state.selection(conn, id),
            ext_data_control_device_v1::Event::PrimarySelection { id: Some(offer) } => {
                offer.destroy();
            }
            ext_data_control_device_v1::Event::Finished => {
                device.destroy();
                state.device = None;
                state.seat.take();
            }
            _ => (),
        }
    }

    event_created_child!(State, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE =>
            (ExtDataControlOfferV1, Mutex::new(Vec::<String>::new())),
    ]);
}

impl Dispatch<ExtDataControlOfferV1, Mutex<Vec<String>>> for State {
    fn event(
        _: &mut Self,
        _: &ExtDataControlOfferV1,
        event: ext_data_control_offer_v1::Event,
        mimes: &Mutex<Vec<String>>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = event {
            mimes.lock().unwrap().push(mime_type);
        }
    }
}

impl Dispatch<ExtDataControlSourceV1, Content> for State {
    fn event(
        state: &mut Self,
        source: &ExtDataControlSourceV1,
        event: ext_data_control_source_v1::Event,
        content: &Content,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_source_v1::Event::Send { mime_type, fd } => {
                if PORTAL.contains(&mime_type.as_str()) {
                    if let Some(paths) = content.paths() {
                        glib::spawn_future_local(async move {
                            // Without a key, the app gets nothing, and pastes nothing.
                            if let Some(key) = portal_key(&paths).await {
                                write(fd, Arc::from([key.as_bytes(), b"\0"].concat()));
                            }
                        });
                    }
                    return;
                }
                let bytes = if mime_type == OWN {
                    Arc::from(&[][..])
                } else {
                    content.bytes(&mime_type)
                };
                write(fd, bytes);
            }
            ext_data_control_source_v1::Event::Cancelled => {
                if state.source.as_ref() == Some(source) {
                    state.source = None;
                }
                source.destroy();
            }
            _ => (),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mimes(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn it_takes_text_before_a_picture_and_leaves_secrets() {
        assert_eq!(
            pick(&mimes(&[
                "text/html",
                "UTF8_STRING",
                "text/plain;charset=utf-8"
            ])),
            Some(vec!["text/plain;charset=utf-8"])
        );
        assert_eq!(
            pick(&mimes(&["text/html", "image/png"])),
            Some(vec!["image/png"])
        );
        // A password manager's copy, and this one's own coming back.
        assert_eq!(pick(&mimes(&["text/plain", SECRET])), None);
        assert_eq!(pick(&mimes(&["text/plain", OWN])), None);
        // Nothing it can show.
        assert_eq!(pick(&mimes(&["image/tiff", "text/html"])), None);
    }

    #[test]
    fn it_keeps_text_worth_keeping() {
        let path = |_: &str| PathBuf::from("/nowhere");
        assert_eq!(
            content(vec![("UTF8_STRING", b"hello".to_vec())], path),
            Some(Content::Text(Arc::from("hello")))
        );
        assert_eq!(content(vec![("text/plain", b"  \n".to_vec())], path), None);
        assert_eq!(content(vec![("text/plain", vec![0xff, 0xfe])], path), None);
        let picture = content(vec![("image/png", vec![1, 2, 3])], |ext| {
            PathBuf::from(format!("/a.{ext}"))
        });
        assert!(
            matches!(picture, Some(Content::Image { path, .. }) if path == Path::new("/a.png"))
        );
    }

    /// What a file manager offers for files it copied, as Nautilus does: `how` they were copied,
    /// with the portal's keys for sandboxed apps.
    const NAUTILUS: &[&str] = &[
        "x-special/gnome-copied-files",
        "text/plain;charset=utf-8",
        "text/uri-list",
        "application/vnd.portal.filetransfer",
        "application/vnd.portal.files",
    ];

    fn nautilus(how: &str) -> impl Fn(&str) -> Vec<u8> + '_ {
        move |mime| match mime {
            "x-special/gnome-copied-files" => {
                format!("{how}\nfile:///v/a%20b.mp4\nfile:///v/c.png").into_bytes()
            }
            "text/uri-list" => b"file:///v/a%20b.mp4\r\nfile:///v/c.png\r\n".to_vec(),
            "text/plain;charset=utf-8" => b"/v/a b.mp4\n/v/c.png".to_vec(),
            _ => b"a key\0".to_vec(),
        }
    }

    /// What's kept from an offer of `offered`, which gives each kind as `given` says.
    fn kept(offered: &[&str], given: impl Fn(&str) -> Vec<u8>) -> Option<Content> {
        let wanted = pick(&mimes(offered))?;
        let read = wanted.into_iter().map(|mime| (mime, given(mime))).collect();
        content(read, |ext| PathBuf::from(format!("/a.{ext}")))
    }

    #[test]
    fn copied_files_are_offered_again_as_the_app_offered_them() {
        let given = nautilus("copy");
        let files = kept(NAUTILUS, &given).unwrap();
        // As files, and as their text, each as it was given, but for the portal's keys, which
        // were made for the app that copied them.
        assert_eq!(
            files.mimes(),
            [
                "x-special/gnome-copied-files",
                "text/plain;charset=utf-8",
                "text/uri-list"
            ]
        );
        for mime in files.mimes() {
            assert_eq!(&*files.bytes(mime), &given(mime)[..], "{mime}");
        }
    }

    #[test]
    fn files_on_this_computer_are_offered_to_sandboxed_apps_too() {
        let files = kept(NAUTILUS, nautilus("copy")).unwrap();
        let mut with_portal = files.mimes();
        with_portal.extend(PORTAL);
        assert_eq!(offers(&files, true), with_portal);
        assert_eq!(offers(&files, false), files.mimes());
        let text = Content::Text(Arc::from("/v/a.mp4"));
        assert_eq!(offers(&text, true), text.mimes());
    }

    #[test]
    fn files_cut_come_back_copied() {
        let files = kept(NAUTILUS, nautilus("cut")).unwrap();
        assert_eq!(
            &*files.bytes(GNOME_FILES),
            b"copy\nfile:///v/a%20b.mp4\nfile:///v/c.png"
        );
        let kde = |mime: &str| match mime {
            KDE_CUT => b"1".to_vec(),
            _ => b"file:///v/a.mp4\r\n".to_vec(),
        };
        let files = kept(&[URI_LIST, KDE_CUT, "text/plain"], kde).unwrap();
        assert_eq!(&*files.bytes(KDE_CUT), b"0");
        assert_eq!(files.mimes(), [URI_LIST, KDE_CUT, "text/plain"]);
    }

    #[test]
    fn a_link_is_text_and_files_are_told_apart_by_their_addresses() {
        let link = |_: &str| b"https://example.org/a\r\n".to_vec();
        let kept_link = kept(&["text/html", URI_LIST, "text/plain"], link);
        assert_eq!(
            kept_link,
            Some(Content::Text(Arc::from("https://example.org/a\r\n")))
        );

        let given = nautilus("copy");
        let a = kept(NAUTILUS, &given).unwrap();
        let b = kept(&[URI_LIST, "text/plain"], &given).unwrap();
        assert!(a.same(&b), "the same files, from another app");
        let one = kept(&[URI_LIST], |_| b"file:///v/c.png".to_vec()).unwrap();
        assert!(!a.same(&one));
        let entry = Entry { id: 1, content: a };
        let names: Vec<String> = entry.files().into_iter().map(|file| file.name).collect();
        assert_eq!(names, ["a b.mp4", "c.png"]);
    }

    #[test]
    fn a_restart_keeps_the_history() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = std::env::temp_dir().join(format!("bento-history-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let picture = |name: &str| {
            let path = dir.join(name);
            std::fs::write(&path, name).unwrap();
            Content::Image {
                mime: String::from("image/png"),
                bytes: Arc::from(name.as_bytes()),
                path,
            }
        };
        let contents = [
            picture("clipboard-7.png"),
            Content::Text(Arc::from("tëxt\n\"quoted\"")),
            kept(NAUTILUS, nautilus("copy")).unwrap(),
        ];
        let entries = contents.into_iter().zip(1..);
        let history = || History {
            entries: entries
                .clone()
                .map(|(content, id)| Entry { id, content })
                .collect(),
            next: 4,
            generation: 7,
        };
        picture("clipboard-3.png");

        history().leave(&dir).unwrap();
        let file = std::fs::metadata(dir.join(HANDED_OVER)).unwrap();
        assert_eq!(file.permissions().mode() & 0o777, 0o600);
        assert_eq!(History::take(&dir), history());
        // The next run has it: only the picture in it is still there.
        let files = std::fs::read_dir(&dir).unwrap();
        let files: Vec<_> = files.map(|file| file.unwrap().file_name()).collect();
        assert_eq!(files, ["clipboard-7.png"]);
        // Nothing was left this time, so nothing comes back, and the picture goes.
        assert_eq!(History::take(&dir), History::default());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir(&dir).unwrap();
    }

    /// Against the session's own document portal: a key from it gives the files back once.
    #[test]
    #[ignore = "needs the session's document portal"]
    fn the_document_portal_gives_files_by_their_key_once() {
        let dir = std::env::temp_dir().join(format!("bento-portal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a b.mp4");
        std::fs::write(&file, b"not a video").unwrap();
        let context = glib::MainContext::default();
        context.block_on(async {
            assert!(portal_is_there().await);
            let key = portal_key(std::slice::from_ref(&file)).await.unwrap();
            let bus = gio::bus_get_future(gio::BusType::Session).await.unwrap();
            let retrieve = || {
                bus.call_future(
                    Some(DOCUMENTS),
                    "/org/freedesktop/portal/documents",
                    "org.freedesktop.portal.FileTransfer",
                    "RetrieveFiles",
                    Some(&glib::Variant::tuple_from_iter([
                        key.to_variant(),
                        glib::VariantDict::new(None).end(),
                    ])),
                    Some(glib::VariantTy::new("(as)").unwrap()),
                    gio::DBusCallFlags::NONE,
                    5000,
                )
            };
            let (paths,) = retrieve().await.unwrap().get::<(Vec<String>,)>().unwrap();
            eprintln!("retrieved {paths:?}");
            assert_eq!(paths.len(), 1);
            assert!(paths[0].ends_with("a b.mp4"), "{paths:?}");
            assert!(retrieve().await.is_err(), "a key is for one paste");

            // From a Flatpak named by `BENTO_PORTAL_APP`, the file is in the portal's own place.
            let Ok(app) = std::env::var("BENTO_PORTAL_APP") else {
                return;
            };
            let key = portal_key(std::slice::from_ref(&file)).await.unwrap();
            let method = "org.freedesktop.portal.FileTransfer.RetrieveFiles";
            let path = "/org/freedesktop/portal/documents";
            let sandboxed = std::process::Command::new("flatpak")
                .args([
                    "run",
                    "--command=gdbus",
                    &app,
                    "call",
                    "--session",
                    "--dest",
                ])
                .args([
                    DOCUMENTS,
                    "--object-path",
                    path,
                    "--method",
                    method,
                    &key,
                    "{}",
                ])
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&sandboxed.stdout);
            eprintln!("{app} retrieved {said}");
            assert!(said.contains("/doc/") && said.contains("a b.mp4"), "{said}");
        });
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn copying_again_moves_it_to_the_front_and_the_oldest_go() {
        let text = |s: &str| Content::Text(Arc::from(s));
        let mut entries = VecDeque::new();
        add(&mut entries, 1, text("a"));
        add(&mut entries, 2, text("b"));
        assert!(add(&mut entries, 3, text("a")).is_empty());
        let ids: Vec<u64> = entries.iter().map(|entry| entry.id).collect();
        assert_eq!(ids, [1, 2]);

        let mut gone = Vec::new();
        for id in 10..10 + KEEP as u64 {
            gone.extend(add(&mut entries, id, text(&id.to_string())));
        }
        assert_eq!(entries.len(), KEEP);
        assert_eq!(gone.len(), 2);
        assert_eq!(entries.back().unwrap().id, 10);
    }
}
