//! A logind session that bento owns: its D-Bus connection, its control of the session and the
//! devices it takes.
//!
//! It follows libseat's logind backend call for call. The difference is that the D-Bus
//! connection is bento's own ([`bus`]), so control of the session can be carried through an exec.
//! With libseat, the exec closes the connection, and logind then revokes every device and resets
//! the VT to text mode before the new image can take control again.
//!
//! To update bento in place, the old image hands the session over ([`LogindSession::hand_over`]),
//! its descriptors survive the exec ([`InheritedSession`]), and the new image carries on with it
//! ([`LogindSession::resume`]) without taking control again. logind never notices: the connection
//! it knows as the session's controller stays open throughout. Devices are the exception: the new
//! image gives each one back and takes it afresh, since the old image's open files still hold what
//! that image made with them.

pub mod bus;
pub mod wire;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::HashMap;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::path::Path;
use std::rc::{Rc, Weak};
use std::{env, fmt, io};

use calloop::ping::{make_ping, Ping, PingSource};
use calloop::{EventSource, Interest, Mode, Poll, PostAction, Readiness, Token, TokenFactory};
use serde::{Deserialize, Serialize};
use smithay::backend::session::{AsErrno, Event as SessionEvent, Session};
use smithay::reexports::rustix;
use smithay::reexports::rustix::fs::OFlags;
use smithay::reexports::rustix::io::{fcntl_dupfd_cloexec, fcntl_setfd, Errno, FdFlags};

use self::bus::{BusError, Connection, ConnectionParts};
use self::wire::{Message, Value};

const LOGIND: &str = "org.freedesktop.login1";
const MANAGER_PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "org.freedesktop.login1.Session";
const SEAT: &str = "org.freedesktop.login1.Seat";
const USER: &str = "org.freedesktop.login1.User";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

#[derive(Debug)]
pub enum Error {
    Bus(BusError),
    Io(io::Error),
    /// logind answered in a shape its API doesn't document.
    UnexpectedReply(&'static str),
    /// bento isn't in a logind session, and its user has no graphical session either.
    NoSession,
    InvalidVt(i32),
    /// The notifier, which owns the session, is gone, or the session was handed over.
    SessionLost,
    /// The session is in the middle of something, like a call, and can't be handed over.
    Busy,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Bus(err) => err.fmt(f),
            Error::Io(err) => err.fmt(f),
            Error::UnexpectedReply(what) => write!(f, "unexpected reply from logind: {what}"),
            Error::NoSession => write!(f, "not in a logind session"),
            Error::InvalidVt(vt) => write!(f, "invalid VT {vt}"),
            Error::SessionLost => write!(f, "the session is closed or was handed over"),
            Error::Busy => write!(f, "the session is busy"),
        }
    }
}

impl std::error::Error for Error {}

impl From<BusError> for Error {
    fn from(err: BusError) -> Self {
        Error::Bus(err)
    }
}

impl From<io::Error> for Error {
    fn from(err: io::Error) -> Self {
        Error::Io(err)
    }
}

impl From<Errno> for Error {
    fn from(err: Errno) -> Self {
        Error::Io(err.into())
    }
}

impl AsErrno for Error {
    fn as_errno(&self) -> Option<i32> {
        match self {
            Error::Io(err) | Error::Bus(BusError::Io(err)) => err.raw_os_error(),
            Error::Bus(BusError::Remote { name, .. })
                if name == "org.freedesktop.DBus.Error.AccessDenied" =>
            {
                Some(libc::EACCES)
            }
            Error::Bus(BusError::TimedOut) => Some(libc::ETIMEDOUT),
            Error::InvalidVt(_) => Some(libc::EINVAL),
            Error::SessionLost => None,
            Error::Busy => Some(libc::EBUSY),
            _ => Some(libc::EIO),
        }
    }
}

/// A device taken from logind, on its way from one image to the next.
#[derive(Debug)]
pub struct HandedOverDevice {
    /// Shares its open file with the descriptor the old image used, and with it DRM master and
    /// the framebuffers on screen.
    pub fd: OwnedFd,
    pub major: u32,
    pub minor: u32,
}

/// Everything a logind session is, taken out of the image that ran it.
#[derive(Debug)]
pub struct SessionHandover {
    conn: ConnectionParts,
    session_path: String,
    seat_path: String,
    seat_name: String,
    logind_name: String,
    active: bool,
    devices: Vec<HandedOverDevice>,
}

/// A [`SessionHandover`] whose descriptors are recorded by number, to survive an exec.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InheritedSession {
    socket: RawFd,
    unique_name: String,
    next_serial: u32,
    unread: Vec<u8>,
    unread_fds: Vec<RawFd>,
    session_path: String,
    seat_path: String,
    seat_name: String,
    logind_name: String,
    active: bool,
    /// Descriptor, major and minor of each device.
    devices: Vec<(RawFd, u32, u32)>,
}

impl SessionHandover {
    /// Gives up ownership of the descriptors and records their numbers. They still close on exec
    /// until [`InheritedSession::survive_exec`].
    pub fn into_inherited(self) -> InheritedSession {
        let SessionHandover {
            conn,
            session_path,
            seat_path,
            seat_name,
            logind_name,
            active,
            devices,
        } = self;

        InheritedSession {
            socket: conn.socket.into_raw_fd(),
            unique_name: conn.unique_name,
            next_serial: conn.next_serial,
            unread: conn.unread,
            unread_fds: conn
                .unread_fds
                .into_iter()
                .map(IntoRawFd::into_raw_fd)
                .collect(),
            session_path,
            seat_path,
            seat_name,
            logind_name,
            active,
            devices: devices
                .into_iter()
                .map(|d| (d.fd.into_raw_fd(), d.major, d.minor))
                .collect(),
        }
    }
}

impl InheritedSession {
    /// Lets the descriptors survive an exec.
    pub fn survive_exec(&self) -> Result<(), Error> {
        let devices = self.devices.iter().map(|&(fd, _, _)| fd);
        for fd in [self.socket]
            .into_iter()
            .chain(self.unread_fds.iter().copied())
            .chain(devices)
        {
            // SAFETY: into_inherited() recorded the descriptor, which nothing else owns.
            fcntl_setfd(unsafe { BorrowedFd::borrow_raw(fd) }, FdFlags::empty())?;
        }
        Ok(())
    }

    /// Takes ownership of the descriptors again, after the exec, or instead of it.
    ///
    /// # Safety
    ///
    /// The descriptors must be the ones [`SessionHandover::into_inherited`] recorded, in this
    /// image or one that exec'd it, and owned by nothing else in it. Call this once.
    pub unsafe fn into_handover(self) -> Result<SessionHandover, Error> {
        let take = |fd: RawFd| -> Result<OwnedFd, Error> {
            // SAFETY: the caller vouches that this image owns the descriptor and nothing else
            // does.
            let fd = unsafe { OwnedFd::from_raw_fd(fd) };
            fcntl_setfd(&fd, FdFlags::CLOEXEC)?;
            Ok(fd)
        };

        let conn = ConnectionParts {
            socket: take(self.socket)?,
            unique_name: self.unique_name,
            next_serial: self.next_serial,
            unread: self.unread,
            unread_fds: self
                .unread_fds
                .into_iter()
                .map(take)
                .collect::<Result<_, _>>()?,
        };
        let devices = self
            .devices
            .into_iter()
            .map(|(fd, major, minor)| {
                Ok(HandedOverDevice {
                    fd: take(fd)?,
                    major,
                    minor,
                })
            })
            .collect::<Result<_, Error>>()?;

        Ok(SessionHandover {
            conn,
            session_path: self.session_path,
            seat_path: self.seat_path,
            seat_name: self.seat_name,
            logind_name: self.logind_name,
            active: self.active,
            devices,
        })
    }
}

struct Inner {
    /// The connection logind knows as the session's controller. `None` once handed over.
    conn: Option<Connection>,
    session_path: String,
    seat_path: String,
    /// logind's unique bus name, which tells its signals from anyone else's.
    logind_name: String,
    active: bool,
    /// The device numbers behind each descriptor taken from logind.
    devices: HashMap<RawFd, (u32, u32)>,
    /// Devices handed over by the previous image that this one hasn't opened again yet.
    inherited: HashMap<(u32, u32), OwnedFd>,
    /// Wakes the notifier for messages that arrived during a call, since the socket won't.
    wake: Ping,
}

impl Inner {
    fn conn(&mut self) -> Result<&mut Connection, Error> {
        self.conn.as_mut().ok_or(Error::SessionLost)
    }

    fn call(
        &mut self,
        path: &str,
        interface: &str,
        member: &str,
        body: Vec<Value>,
    ) -> Result<Message, Error> {
        let conn = self.conn()?;
        let reply = conn.call(LOGIND, path, interface, member, body);
        if conn.has_incoming() {
            self.wake.ping();
        }
        Ok(reply?)
    }

    fn call_session(&mut self, member: &str, body: Vec<Value>) -> Result<Message, Error> {
        let path = self.session_path.clone();
        self.call(&path, SESSION, member, body)
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        // A session that was handed over lives on in another image.
        let Some(conn) = &mut self.conn else { return };
        debug!("releasing control of the logind session");
        if let Err(err) = conn.call_no_reply(
            LOGIND,
            &self.session_path,
            SESSION,
            "ReleaseControl",
            vec![],
        ) {
            debug!("error releasing control of the logind session: {err}");
        }
    }
}

/// [`Session`] through logind.
#[derive(Clone)]
pub struct LogindSession {
    inner: Weak<RefCell<Inner>>,
    seat_name: String,
}

impl fmt::Debug for LogindSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LogindSession")
            .field("seat_name", &self.seat_name)
            .finish_non_exhaustive()
    }
}

/// Delivers the session's pauses and activations, and owns the session.
pub struct LogindSessionNotifier {
    inner: Rc<RefCell<Inner>>,
    wake: PingSource,
    /// The connection's socket, which stays registered after a handover until the notifier is
    /// removed.
    socket: RawFd,
}

impl fmt::Debug for LogindSessionNotifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LogindSessionNotifier")
            .finish_non_exhaustive()
    }
}

impl LogindSession {
    /// Takes control of the logind session bento runs in.
    pub fn new() -> Result<(LogindSession, LogindSessionNotifier), Error> {
        Self::take_control(Connection::system()?)
    }

    fn take_control(mut conn: Connection) -> Result<(LogindSession, LogindSessionNotifier), Error> {
        // Everything that can fail on bento's side comes before TakeControl.
        let (wake, wake_source) = make_ping()?;

        let session_path = find_session(&mut conn)?;
        let seat = property(&mut conn, &session_path, SESSION, "Seat")?;
        let Some([Value::Str(seat_name), Value::ObjectPath(seat_path)]) = seat.as_struct() else {
            return Err(Error::UnexpectedReply(
                "the session's Seat isn't a name and a path",
            ));
        };
        let (seat_name, seat_path) = (seat_name.clone(), seat_path.clone());
        let logind_name = conn.name_owner(LOGIND)?;

        for (interface, member) in [(SESSION, "PauseDevice"), (PROPERTIES, "PropertiesChanged")] {
            conn.add_match(&format!(
                "type='signal',sender='{LOGIND}',path='{session_path}',\
                 interface='{interface}',member='{member}'"
            ))?;
        }

        let active = property(&mut conn, &session_path, SESSION, "Active")?
            .as_bool()
            .ok_or(Error::UnexpectedReply(
                "the session's Active isn't a boolean",
            ))?;

        let force = Value::Bool(false);
        conn.call(LOGIND, &session_path, SESSION, "TakeControl", vec![force])?;
        if let Ok(kind) = env::var("XDG_SESSION_TYPE") {
            let kind = Value::Str(kind);
            if let Err(err) = conn.call(LOGIND, &session_path, SESSION, "SetType", vec![kind]) {
                debug!("error setting the logind session type: {err}");
            }
        }
        info!("took control of logind session {session_path} on {seat_name}");

        let inner = Inner {
            conn: Some(conn),
            session_path,
            seat_path,
            logind_name,
            active,
            devices: HashMap::new(),
            inherited: HashMap::new(),
            wake,
        };
        Ok(Self::assemble(inner, seat_name, wake_source))
    }

    /// Carries on with a session that another image handed over, without taking control again.
    /// [`Session::open`] gives each handed-over device back to logind and takes it afresh.
    ///
    /// Signals that logind sent during the exec are waiting on the connection, and are handled
    /// as usual, including pauses that still need confirming.
    pub fn resume(
        handover: SessionHandover,
    ) -> Result<(LogindSession, LogindSessionNotifier), Error> {
        let (wake, wake_source) = make_ping()?;
        let conn = Connection::from_parts(handover.conn)?;
        info!(
            "carrying on with logind session {} on {}",
            handover.session_path, handover.seat_name
        );
        let inner = Inner {
            conn: Some(conn),
            session_path: handover.session_path,
            seat_path: handover.seat_path,
            logind_name: handover.logind_name,
            active: handover.active,
            devices: HashMap::new(),
            inherited: handover
                .devices
                .into_iter()
                .map(|device| ((device.major, device.minor), device.fd))
                .collect(),
            wake,
        };
        Ok(Self::assemble(inner, handover.seat_name, wake_source))
    }

    fn assemble(
        inner: Inner,
        seat_name: String,
        wake_source: PingSource,
    ) -> (LogindSession, LogindSessionNotifier) {
        let conn = inner.conn.as_ref().unwrap();
        let socket = conn.as_fd().as_raw_fd();
        if conn.has_incoming() {
            inner.wake.ping();
        }
        let inner = Rc::new(RefCell::new(inner));
        let session = LogindSession {
            inner: Rc::downgrade(&inner),
            seat_name,
        };
        let notifier = LogindSessionNotifier {
            inner,
            wake: wake_source,
            socket,
        };
        (session, notifier)
    }

    /// Takes the session out of this image, for another to [`resume`](Self::resume) after an
    /// exec.
    ///
    /// The session stops working here: its connection now belongs to the handover, and logind
    /// knows that connection as the controller. Devices stay usable through the descriptors this
    /// image holds, which share their open files with the handed-over ones.
    ///
    /// It never panics, so that it can run while bento is panicking.
    pub fn hand_over(&self) -> Result<SessionHandover, Error> {
        let rc = self.inner()?;
        let mut inner = rc.try_borrow_mut().map_err(|_| Error::Busy)?;
        inner.conn()?;

        let mut devices = Vec::new();
        for (&raw, &(major, minor)) in &inner.devices {
            // SAFETY: open() handed this descriptor out and close() hasn't taken it back, so its
            // owner still holds it open.
            let fd = unsafe { BorrowedFd::borrow_raw(raw) };
            let same_device = rustix::fs::fstat(fd).is_ok_and(|stat| {
                let rdev = stat.st_rdev;
                (rustix::fs::major(rdev), rustix::fs::minor(rdev)) == (major, minor)
            });
            if !same_device {
                warn!("not handing over device {major}:{minor}: its descriptor changed");
                continue;
            }
            let fd = fcntl_dupfd_cloexec(fd, 0)?;
            devices.push(HandedOverDevice { fd, major, minor });
        }
        // Devices this image inherited but never opened again pass on as they are.
        for ((major, minor), fd) in inner.inherited.drain() {
            devices.push(HandedOverDevice { fd, major, minor });
        }

        let conn = inner.conn.take().unwrap();
        info!("handing over logind session {}", inner.session_path);
        Ok(SessionHandover {
            conn: conn.into_parts(),
            session_path: inner.session_path.clone(),
            seat_path: inner.seat_path.clone(),
            seat_name: self.seat_name.clone(),
            logind_name: inner.logind_name.clone(),
            active: inner.active,
            devices,
        })
    }

    /// Carries on with a session that [`hand_over`](Self::hand_over) took out of this image, for
    /// a handover that didn't happen. Call it before the event loop runs again, since the
    /// notifier lets go of a session that's handed over.
    pub fn take_back(&self, handover: SessionHandover) -> Result<(), Error> {
        let rc = self.inner()?;
        let mut inner = rc.try_borrow_mut().map_err(|_| Error::Busy)?;
        if inner.conn.is_some() {
            return Err(Error::Busy);
        }
        inner.conn = Some(Connection::from_parts(handover.conn)?);
        for device in handover.devices {
            // The ones this image has open went as copies; the others were inherited unopened.
            let open = inner
                .devices
                .values()
                .any(|&numbers| numbers == (device.major, device.minor));
            if !open {
                inner
                    .inherited
                    .insert((device.major, device.minor), device.fd);
            }
        }
        if inner.conn.as_ref().is_some_and(Connection::has_incoming) {
            inner.wake.ping();
        }
        info!("took back logind session {}", inner.session_path);
        Ok(())
    }

    /// Gives logind back the handed-over devices that this image didn't open again, for example
    /// because they went away during the exec. Call once the backend has opened its devices.
    pub fn release_unclaimed_devices(&self) -> Result<(), Error> {
        let rc = self.inner()?;
        let mut inner = rc.borrow_mut();
        let unclaimed: Vec<_> = inner.inherited.drain().collect();
        for ((major, minor), fd) in unclaimed {
            debug!("releasing unclaimed device {major}:{minor}");
            let body = vec![Value::U32(major), Value::U32(minor)];
            if let Err(err) = inner.call_session("ReleaseDevice", body) {
                warn!("error releasing device {major}:{minor}: {err}");
            }
            drop(fd);
        }
        Ok(())
    }

    fn inner(&self) -> Result<Rc<RefCell<Inner>>, Error> {
        self.inner.upgrade().ok_or(Error::SessionLost)
    }
}

impl Session for LogindSession {
    type Error = Error;

    fn open(&mut self, path: &Path, _flags: OFlags) -> Result<OwnedFd, Error> {
        // logind opens the device itself, with the flags compositors want.
        let rdev = rustix::fs::stat(path)?.st_rdev;
        let (major, minor) = (rustix::fs::major(rdev), rustix::fs::minor(rdev));

        let rc = self.inner()?;
        let mut inner = rc.borrow_mut();
        let body = vec![Value::U32(major), Value::U32(minor)];
        // The previous image's file still holds what that image made with it, such as a DRM
        // file's framebuffers and buffers, which smithay can't set a device up over and which
        // would stay allocated for as long as the file is open. logind still counts the device
        // as taken, so taking it afresh means giving it back first.
        let old = inner.inherited.remove(&(major, minor));
        if old.is_some() {
            debug!("giving back device {path:?} from the previous image");
            inner.call_session("ReleaseDevice", body.clone())?;
        }
        debug!("taking device {path:?}");
        let reply = inner.call_session("TakeDevice", body)?;
        let fd = reply.into_fd(0).ok_or(Error::UnexpectedReply(
            "TakeDevice didn't return a file descriptor",
        ))?;
        // The old file closes only now that the new one is open: a DRM device's last file
        // closing hands the screen back to the text console for a moment.
        drop(old);
        inner.devices.insert(fd.as_raw_fd(), (major, minor));
        Ok(fd)
    }

    fn close(&mut self, fd: OwnedFd) -> Result<(), Error> {
        let rc = self.inner()?;
        let mut inner = rc.borrow_mut();
        let (major, minor) = match inner.devices.remove(&fd.as_raw_fd()) {
            Some(device) => device,
            None => {
                let rdev = rustix::fs::fstat(&fd)?.st_rdev;
                (rustix::fs::major(rdev), rustix::fs::minor(rdev))
            }
        };
        debug!("releasing device {major}:{minor}");
        inner.call_session("ReleaseDevice", vec![Value::U32(major), Value::U32(minor)])?;
        Ok(())
    }

    fn change_vt(&mut self, vt: i32) -> Result<(), Error> {
        let vt = u32::try_from(vt).map_err(|_| Error::InvalidVt(vt))?;
        debug!("switching to VT {vt}");
        let rc = self.inner()?;
        let mut inner = rc.borrow_mut();
        let seat_path = inner.seat_path.clone();
        inner.call(&seat_path, SEAT, "SwitchTo", vec![Value::U32(vt)])?;
        Ok(())
    }

    fn is_active(&self) -> bool {
        self.inner
            .upgrade()
            .is_some_and(|inner| inner.borrow().active)
    }

    fn seat(&self) -> String {
        self.seat_name.clone()
    }
}

impl LogindSessionNotifier {
    fn handle<F>(&self, message: Message, callback: &mut F)
    where
        F: FnMut(SessionEvent, &mut ()),
    {
        let ours = message.path.as_deref() == Some(self.inner.borrow().session_path.as_str());
        if !ours {
            return;
        }

        if message.is_signal(SESSION, "PauseDevice") {
            if !self.is_from_logind(&message) {
                return;
            }
            let [Value::U32(major), Value::U32(minor), Value::Str(kind)] = &message.body[..] else {
                warn!("ignoring a PauseDevice signal of the wrong shape");
                return;
            };
            match kind.as_str() {
                "gone" => debug!("device {major}:{minor} is gone"),
                "pause" => {
                    debug!("logind is pausing device {major}:{minor}");
                    // Pause first: logind expects the device to be idle once we say we're done.
                    self.set_active(false, callback);
                    let mut inner = self.inner.borrow_mut();
                    let path = inner.session_path.clone();
                    let body = vec![Value::U32(*major), Value::U32(*minor)];
                    let done = inner.conn().and_then(|conn| {
                        let member = "PauseDeviceComplete";
                        Ok(conn.call_no_reply(LOGIND, &path, SESSION, member, body)?)
                    });
                    if let Err(err) = done {
                        warn!("error confirming the pause of device {major}:{minor}: {err}");
                    }
                }
                // "force": the device is already taken away, and the session's Active
                // property is about to say so.
                _ => debug!("logind paused device {major}:{minor} ({kind})"),
            }
        } else if message.is_signal(PROPERTIES, "PropertiesChanged") {
            if !self.is_from_logind(&message) {
                return;
            }
            let [Value::Str(interface), changed, invalidated] = &message.body[..] else {
                warn!("ignoring a PropertiesChanged signal of the wrong shape");
                return;
            };
            if interface != SESSION {
                return;
            }

            let mut active = None;
            for entry in changed.as_array().unwrap_or_default() {
                if let Value::DictEntry(key, value) = entry {
                    if key.as_str() == Some("Active") {
                        active = value.as_variant().and_then(Value::as_bool);
                    }
                }
            }
            let invalidated = invalidated.as_array().unwrap_or_default();
            if invalidated
                .iter()
                .any(|name| name.as_str() == Some("Active"))
            {
                let mut inner = self.inner.borrow_mut();
                let path = inner.session_path.clone();
                let value = inner
                    .conn()
                    .and_then(|conn| property(conn, &path, SESSION, "Active"));
                match value {
                    Ok(value) => active = value.as_bool(),
                    Err(err) => warn!("error reading whether the session is active: {err}"),
                }
            }
            if let Some(active) = active {
                self.set_active(active, callback);
            }
        }
    }

    /// Whether logind sent `message`, as opposed to any other peer on the bus.
    fn is_from_logind(&self, message: &Message) -> bool {
        let mut inner = self.inner.borrow_mut();
        if message.sender.as_deref() == Some(inner.logind_name.as_str()) {
            return true;
        }
        // logind may have restarted under a new name.
        match inner.conn().and_then(|conn| Ok(conn.name_owner(LOGIND)?)) {
            Ok(name) => inner.logind_name = name,
            Err(err) => warn!("error looking up logind on the bus: {err}"),
        }
        let from_logind = message.sender.as_deref() == Some(inner.logind_name.as_str());
        if !from_logind {
            warn!(
                "ignoring a session signal from {:?}, which isn't logind",
                message.sender
            );
        }
        from_logind
    }

    fn set_active<F>(&self, active: bool, callback: &mut F)
    where
        F: FnMut(SessionEvent, &mut ()),
    {
        {
            let mut inner = self.inner.borrow_mut();
            if inner.active == active {
                return;
            }
            inner.active = active;
        }
        // The borrow ends first: the callback opens and closes devices through the session.
        if active {
            debug!("the session became active");
            callback(SessionEvent::ActivateSession, &mut ());
        } else {
            debug!("the session was paused");
            callback(SessionEvent::PauseSession, &mut ());
        }
    }

    fn socket(&self) -> BorrowedFd<'_> {
        // SAFETY: the socket is open while the connection lives here, and after a handover until
        // the exec, which is all the time the notifier is registered for.
        unsafe { BorrowedFd::borrow_raw(self.socket) }
    }
}

impl EventSource for LogindSessionNotifier {
    type Event = SessionEvent;
    type Metadata = ();
    type Ret = ();
    type Error = Error;

    fn process_events<F>(
        &mut self,
        readiness: Readiness,
        token: Token,
        mut callback: F,
    ) -> Result<PostAction, Error>
    where
        F: FnMut(SessionEvent, &mut ()),
    {
        // A ping only means "messages are waiting", which the loop below handles anyway.
        let _ = self.wake.process_events(readiness, token, |(), &mut ()| {});

        let read = match self.inner.borrow_mut().conn.as_mut() {
            Some(conn) => conn.read_available(),
            // Handed over: the connection carries on elsewhere.
            None => return Ok(PostAction::Remove),
        };
        if let Err(err) = read {
            error!("lost the D-Bus connection to logind: {err}");
            return Ok(PostAction::Remove);
        }
        loop {
            let message = self
                .inner
                .borrow_mut()
                .conn
                .as_mut()
                .and_then(Connection::pop_incoming);
            let Some(message) = message else { break };
            self.handle(message, &mut callback);
        }
        Ok(PostAction::Continue)
    }

    fn register(&mut self, poll: &mut Poll, factory: &mut TokenFactory) -> calloop::Result<()> {
        self.wake.register(poll, factory)?;
        // SAFETY: the socket stays open for as long as the notifier is registered.
        unsafe { poll.register(self.socket(), Interest::READ, Mode::Level, factory.token()) }
    }

    fn reregister(&mut self, poll: &mut Poll, factory: &mut TokenFactory) -> calloop::Result<()> {
        self.wake.reregister(poll, factory)?;
        poll.reregister(self.socket(), Interest::READ, Mode::Level, factory.token())
    }

    fn unregister(&mut self, poll: &mut Poll) -> calloop::Result<()> {
        self.wake.unregister(poll)?;
        let result = poll.unregister(self.socket());
        // After a handover, whoever owns the socket now may have closed it already.
        if self.inner.borrow().conn.is_none() {
            return Ok(());
        }
        result
    }
}

/// The object path of the logind session bento runs in, found the way libseat finds it.
fn find_session(conn: &mut Connection) -> Result<String, Error> {
    if let Ok(id) = env::var("XDG_SESSION_ID") {
        let reply = conn.call(
            LOGIND,
            MANAGER_PATH,
            MANAGER,
            "GetSession",
            vec![Value::Str(id)],
        )?;
        return first_path(&reply);
    }

    let pid = Value::U32(std::process::id());
    match conn.call(LOGIND, MANAGER_PATH, MANAGER, "GetSessionByPID", vec![pid]) {
        Ok(reply) => return first_path(&reply),
        Err(err) => debug!("bento isn't in a logind session itself: {err}"),
    }

    // Use the user's graphical session, when bento runs outside of it.
    let uid = Value::U32(rustix::process::getuid().as_raw());
    let user = conn.call(LOGIND, MANAGER_PATH, MANAGER, "GetUser", vec![uid])?;
    let display = property(conn, &first_path(&user)?, USER, "Display")?;
    match display.as_struct() {
        Some([_, Value::ObjectPath(path)]) if path != "/" => Ok(path.clone()),
        _ => Err(Error::NoSession),
    }
}

fn first_path(reply: &Message) -> Result<String, Error> {
    match reply.body.first() {
        Some(Value::ObjectPath(path)) => Ok(path.clone()),
        _ => Err(Error::UnexpectedReply("expected an object path")),
    }
}

/// Reads one property of a logind object.
fn property(
    conn: &mut Connection,
    path: &str,
    interface: &str,
    name: &str,
) -> Result<Value, Error> {
    let body = vec![
        Value::Str(interface.to_owned()),
        Value::Str(name.to_owned()),
    ];
    let reply = conn.call(LOGIND, path, PROPERTIES, "Get", body)?;
    match reply.body.into_iter().next() {
        Some(Value::Variant(value)) => Ok(*value),
        _ => Err(Error::UnexpectedReply(
            "Properties.Get didn't return a variant",
        )),
    }
}
