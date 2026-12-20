//! A logind session that bento owns: its D-Bus connection, its control of the session and the
//! devices it takes.
//!
//! It follows libseat's logind backend call for call. The difference is that the D-Bus
//! connection is bento's own ([`bus`]), so control of the session can be carried through an exec.
//! With libseat, the exec closes the connection, and logind then revokes every device and resets
//! the VT to text mode before the new image can take control again.

pub mod bus;
pub mod wire;

use std::cell::RefCell;
use std::collections::HashMap;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::path::Path;
use std::rc::{Rc, Weak};
use std::{env, fmt, io};

use calloop::ping::{make_ping, Ping, PingSource};
use calloop::{EventSource, Interest, Mode, Poll, PostAction, Readiness, Token, TokenFactory};
use smithay::backend::session::{AsErrno, Event as SessionEvent, Session};
use smithay::reexports::rustix;
use smithay::reexports::rustix::fs::OFlags;
use smithay::reexports::rustix::io::Errno;

use self::bus::{BusError, Connection};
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
    /// The notifier, which owns the session, is gone.
    SessionLost,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Bus(err) => err.fmt(f),
            Error::Io(err) => err.fmt(f),
            Error::UnexpectedReply(what) => write!(f, "unexpected reply from logind: {what}"),
            Error::NoSession => write!(f, "not in a logind session"),
            Error::InvalidVt(vt) => write!(f, "invalid VT {vt}"),
            Error::SessionLost => write!(f, "the session is already closed"),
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
            _ => Some(libc::EIO),
        }
    }
}

struct Inner {
    conn: Connection,
    session_path: String,
    seat_path: String,
    /// logind's unique bus name, which tells its signals from anyone else's.
    logind_name: String,
    active: bool,
    /// The device numbers behind each descriptor taken from logind.
    devices: HashMap<RawFd, (u32, u32)>,
    /// Wakes the notifier for messages that arrived during a call, since the socket won't.
    wake: Ping,
}

impl Inner {
    fn call(
        &mut self,
        path: &str,
        interface: &str,
        member: &str,
        body: Vec<Value>,
    ) -> Result<Message, Error> {
        let reply = self.conn.call(LOGIND, path, interface, member, body);
        if self.conn.has_incoming() {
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
        debug!("releasing control of the logind session");
        let path = self.session_path.clone();
        if let Err(err) = self
            .conn
            .call_no_reply(LOGIND, &path, SESSION, "ReleaseControl", vec![])
        {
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
        // Everything that can fail on bento's side comes before TakeControl.
        let (wake, wake_source) = make_ping()?;

        let mut conn = Connection::system()?;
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

        if conn.has_incoming() {
            wake.ping();
        }
        let inner = Rc::new(RefCell::new(Inner {
            conn,
            session_path,
            seat_path,
            logind_name,
            active,
            devices: HashMap::new(),
            wake,
        }));
        let session = LogindSession {
            inner: Rc::downgrade(&inner),
            seat_name,
        };
        let notifier = LogindSessionNotifier {
            inner,
            wake: wake_source,
        };
        Ok((session, notifier))
    }

    fn inner(&self) -> Result<Rc<RefCell<Inner>>, Error> {
        self.inner.upgrade().ok_or(Error::SessionLost)
    }
}

impl Session for LogindSession {
    type Error = Error;

    fn open(&mut self, path: &Path, _flags: OFlags) -> Result<OwnedFd, Error> {
        // logind opens the device itself, with the flags compositors want.
        debug!("taking device {path:?}");
        let rdev = rustix::fs::stat(path)?.st_rdev;
        let (major, minor) = (rustix::fs::major(rdev), rustix::fs::minor(rdev));

        let rc = self.inner()?;
        let mut inner = rc.borrow_mut();
        let body = vec![Value::U32(major), Value::U32(minor)];
        let reply = inner.call_session("TakeDevice", body)?;
        let fd = reply.into_fd(0).ok_or(Error::UnexpectedReply(
            "TakeDevice didn't return a file descriptor",
        ))?;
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
                    let done = inner.conn.call_no_reply(
                        LOGIND,
                        &path,
                        SESSION,
                        "PauseDeviceComplete",
                        body,
                    );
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
                match property(&mut inner.conn, &path, SESSION, "Active") {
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
        match inner.conn.name_owner(LOGIND) {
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

        if let Err(err) = self.inner.borrow_mut().conn.read_available() {
            error!("lost the D-Bus connection to logind: {err}");
            return Ok(PostAction::Remove);
        }
        loop {
            let message = self.inner.borrow_mut().conn.pop_incoming();
            let Some(message) = message else { break };
            self.handle(message, &mut callback);
        }
        Ok(PostAction::Continue)
    }

    fn register(&mut self, poll: &mut Poll, factory: &mut TokenFactory) -> calloop::Result<()> {
        self.wake.register(poll, factory)?;
        let inner = self.inner.borrow();
        // SAFETY: the notifier owns the connection, so the socket outlives the registration.
        unsafe {
            poll.register(
                inner.conn.as_fd(),
                Interest::READ,
                Mode::Level,
                factory.token(),
            )
        }
    }

    fn reregister(&mut self, poll: &mut Poll, factory: &mut TokenFactory) -> calloop::Result<()> {
        self.wake.reregister(poll, factory)?;
        let inner = self.inner.borrow();
        poll.reregister(
            inner.conn.as_fd(),
            Interest::READ,
            Mode::Level,
            factory.token(),
        )
    }

    fn unregister(&mut self, poll: &mut Poll) -> calloop::Result<()> {
        self.wake.unregister(poll)?;
        poll.unregister(self.inner.borrow().conn.as_fd())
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads, without taking control of anything, what [`LogindSession::new`] reads.
    #[test]
    #[ignore = "talks to logind on the system bus"]
    fn finds_this_session() {
        let mut conn = Connection::system().unwrap();
        let path = find_session(&mut conn).unwrap();
        assert!(
            path.starts_with("/org/freedesktop/login1/session/"),
            "{path}"
        );

        let seat = property(&mut conn, &path, SESSION, "Seat").unwrap();
        let Some([Value::Str(name), Value::ObjectPath(seat_path)]) = seat.as_struct() else {
            panic!("Seat is {seat:?}");
        };
        assert!(
            seat_path.starts_with("/org/freedesktop/login1/seat/"),
            "{seat_path}"
        );

        let active = property(&mut conn, &path, SESSION, "Active").unwrap();
        assert!(active.as_bool().is_some(), "Active is {active:?}");
        assert!(conn.name_owner(LOGIND).unwrap().starts_with(':'));
        eprintln!("session {path} on {name}, active: {active:?}");
    }
}
