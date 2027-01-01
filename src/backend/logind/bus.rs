//! A connection to the D-Bus system bus that bento owns down to the socket.
//!
//! A connection can be taken apart into its socket and the little state around it
//! ([`ConnectionParts`]), and put back together in a new process image after an exec. It then
//! carries on without authenticating again, and the bus and its peers never see it change hands.
//! zbus and sd-bus both authenticate when they connect and can't take over a live connection,
//! which is why bento has this one.

use std::collections::VecDeque;
use std::io::{self, IoSlice, IoSliceMut, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{env, fmt};

use smithay::reexports::rustix;
use smithay::reexports::rustix::event::{poll, PollFd, PollFlags, Timespec};
use smithay::reexports::rustix::io::Errno;
use smithay::reexports::rustix::net::{
    recvmsg, sendmsg, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags,
    SendAncillaryBuffer, SendAncillaryMessage, SendFlags,
};

use super::wire::{Message, MessageKind, Value, WireError, NO_REPLY_EXPECTED};

const DEFAULT_SYSTEM_BUS: &str = "unix:path=/run/dbus/system_bus_socket";
/// How long a call waits for its reply, the same as sd-bus.
const CALL_TIMEOUT: Duration = Duration::from_secs(25);
/// The most file descriptors the kernel passes in one message (`SCM_MAX_FD`).
const MAX_FDS: usize = 253;

const BUS_NAME: &str = "org.freedesktop.DBus";
const BUS_PATH: &str = "/org/freedesktop/DBus";

#[derive(Debug)]
pub enum BusError {
    Io(io::Error),
    Auth(String),
    Wire(WireError),
    /// The other side answered with a D-Bus error.
    Remote {
        name: String,
        message: String,
    },
    TimedOut,
}

impl fmt::Display for BusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BusError::Io(err) => write!(f, "D-Bus connection error: {err}"),
            BusError::Auth(err) => write!(f, "D-Bus authentication failed: {err}"),
            BusError::Wire(err) => err.fmt(f),
            BusError::Remote { name, message } => write!(f, "{name}: {message}"),
            BusError::TimedOut => write!(f, "D-Bus call timed out"),
        }
    }
}

impl std::error::Error for BusError {}

impl From<io::Error> for BusError {
    fn from(err: io::Error) -> Self {
        BusError::Io(err)
    }
}

impl From<Errno> for BusError {
    fn from(err: Errno) -> Self {
        BusError::Io(err.into())
    }
}

impl From<WireError> for BusError {
    fn from(err: WireError) -> Self {
        BusError::Wire(err)
    }
}

/// Everything a [`Connection`] is, for rebuilding it in a new process image.
#[derive(Debug)]
pub struct ConnectionParts {
    pub socket: OwnedFd,
    pub unique_name: String,
    pub next_serial: u32,
    /// Messages read from the socket but not handled yet, in wire format.
    pub unread: Vec<u8>,
    /// The file descriptors that came with `unread`, in order.
    pub unread_fds: Vec<OwnedFd>,
}

#[derive(Debug)]
pub struct Connection {
    socket: UnixStream,
    unique_name: String,
    next_serial: u32,
    /// Bytes read from the socket that don't make a whole message yet.
    read_buf: Vec<u8>,
    /// File descriptors that arrived with `read_buf`.
    read_fds: VecDeque<OwnedFd>,
    /// Whole messages that nothing has taken yet.
    incoming: VecDeque<Message>,
}

impl Connection {
    /// Connects and authenticates to the system bus.
    pub fn system() -> Result<Self, BusError> {
        let address =
            env::var("DBUS_SYSTEM_BUS_ADDRESS").unwrap_or_else(|_| DEFAULT_SYSTEM_BUS.to_owned());
        let path = unix_path(&address).ok_or_else(|| {
            BusError::Auth(format!(
                "no unix socket path in the bus address {address:?}"
            ))
        })?;
        Self::connect(&path)
    }

    /// Connects and authenticates to the bus listening at `path`.
    pub fn connect(path: &Path) -> Result<Self, BusError> {
        Self::authenticate(UnixStream::connect(path)?)
    }

    fn authenticate(mut socket: UnixStream) -> Result<Self, BusError> {
        // EXTERNAL authentication: the bus reads our uid from the socket's credentials, and we
        // state it as the hex-encoded decimal string.
        let uid = rustix::process::getuid().as_raw().to_string();
        let uid: String = uid.bytes().map(|b| format!("{b:02x}")).collect();
        socket.write_all(b"\0")?;
        socket.write_all(format!("AUTH EXTERNAL {uid}\r\n").as_bytes())?;
        let reply = read_auth_line(&mut socket)?;
        if !reply.starts_with("OK ") {
            return Err(BusError::Auth(format!("the bus answered {reply:?}")));
        }
        socket.write_all(b"NEGOTIATE_UNIX_FD\r\n")?;
        let reply = read_auth_line(&mut socket)?;
        if reply != "AGREE_UNIX_FD" {
            return Err(BusError::Auth(format!(
                "the bus won't pass file descriptors: {reply:?}"
            )));
        }
        socket.write_all(b"BEGIN\r\n")?;

        let mut conn = Self {
            socket,
            unique_name: String::new(),
            next_serial: 1,
            read_buf: Vec::new(),
            read_fds: VecDeque::new(),
            incoming: VecDeque::new(),
        };
        let reply = conn.call(BUS_NAME, BUS_PATH, BUS_NAME, "Hello", vec![])?;
        conn.unique_name = reply
            .body
            .first()
            .and_then(Value::as_str)
            .ok_or_else(|| BusError::Auth("Hello didn't return a name".to_owned()))?
            .to_owned();
        Ok(conn)
    }

    /// Takes the connection apart, for [`Connection::from_parts`] in another process image.
    pub fn into_parts(self) -> ConnectionParts {
        let mut unread = Vec::new();
        let mut unread_fds = Vec::new();
        // Messages already read come before the bytes still waiting to make whole ones.
        for message in self.incoming {
            unread.extend(message.encode());
            unread_fds.extend(message.fds);
        }
        unread.extend(self.read_buf);
        unread_fds.extend(self.read_fds);
        ConnectionParts {
            socket: self.socket.into(),
            unique_name: self.unique_name,
            next_serial: self.next_serial,
            unread,
            unread_fds,
        }
    }

    /// Carries on with a connection taken apart by [`Connection::into_parts`].
    pub fn from_parts(parts: ConnectionParts) -> Result<Self, BusError> {
        let mut conn = Self {
            socket: UnixStream::from(parts.socket),
            unique_name: parts.unique_name,
            next_serial: parts.next_serial,
            read_buf: parts.unread,
            read_fds: parts.unread_fds.into(),
            incoming: VecDeque::new(),
        };
        conn.take_whole_messages()?;
        Ok(conn)
    }

    pub fn unique_name(&self) -> &str {
        &self.unique_name
    }

    pub fn as_fd(&self) -> BorrowedFd<'_> {
        self.socket.as_fd()
    }

    /// Whether messages are waiting in [`Connection::pop_incoming`].
    pub fn has_incoming(&self) -> bool {
        !self.incoming.is_empty()
    }

    /// The oldest message that nothing has taken yet.
    pub fn pop_incoming(&mut self) -> Option<Message> {
        self.incoming.pop_front()
    }

    /// Sends a message, giving it the next serial, which it returns.
    pub fn send(&mut self, message: &mut Message) -> Result<u32, BusError> {
        message.serial = self.next_serial;
        self.next_serial = self.next_serial.checked_add(1).unwrap_or(1);
        let bytes = message.encode();
        let mut sent = 0;
        if !message.fds.is_empty() {
            // The descriptors travel with the message's first bytes.
            let fds: Vec<BorrowedFd> = message.fds.iter().map(AsFd::as_fd).collect();
            let mut space = vec![MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(fds.len()))];
            let mut control = SendAncillaryBuffer::new(&mut space);
            control.push(SendAncillaryMessage::ScmRights(&fds));
            sent = sendmsg(
                &self.socket,
                &[IoSlice::new(&bytes)],
                &mut control,
                SendFlags::NOSIGNAL,
            )?;
        }
        self.socket.write_all(&bytes[sent..])?;
        Ok(message.serial)
    }

    /// Calls a method and waits for its reply. Other messages that arrive meanwhile wait in
    /// [`Connection::pop_incoming`].
    pub fn call(
        &mut self,
        destination: &str,
        path: &str,
        interface: &str,
        member: &str,
        body: Vec<Value>,
    ) -> Result<Message, BusError> {
        let mut message = Message::method_call(destination, path, interface, member, body);
        let serial = self.send(&mut message)?;
        let deadline = Instant::now() + CALL_TIMEOUT;
        loop {
            let is_reply = |m: &Message| {
                m.reply_serial == Some(serial)
                    && matches!(m.kind, MessageKind::MethodReturn | MessageKind::Error)
            };
            if let Some(index) = self.incoming.iter().position(is_reply) {
                let reply = self.incoming.remove(index).unwrap();
                if reply.kind == MessageKind::Error {
                    return Err(BusError::Remote {
                        name: reply.error_name.unwrap_or_default(),
                        message: reply
                            .body
                            .first()
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                    });
                }
                return Ok(reply);
            }

            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(BusError::TimedOut);
            }
            self.wait_readable(left)?;
            self.read_available()?;
        }
    }

    /// Calls a method without asking for a reply.
    pub fn call_no_reply(
        &mut self,
        destination: &str,
        path: &str,
        interface: &str,
        member: &str,
        body: Vec<Value>,
    ) -> Result<(), BusError> {
        let mut message = Message::method_call(destination, path, interface, member, body);
        message.flags |= NO_REPLY_EXPECTED;
        self.send(&mut message)?;
        Ok(())
    }

    /// Asks the bus to route the signals that `rule` matches to us.
    pub fn add_match(&mut self, rule: &str) -> Result<(), BusError> {
        let rule = Value::Str(rule.to_owned());
        self.call(BUS_NAME, BUS_PATH, BUS_NAME, "AddMatch", vec![rule])?;
        Ok(())
    }

    /// The unique name that currently owns `name`.
    pub fn name_owner(&mut self, name: &str) -> Result<String, BusError> {
        let name = Value::Str(name.to_owned());
        let reply = self.call(BUS_NAME, BUS_PATH, BUS_NAME, "GetNameOwner", vec![name])?;
        Ok(reply
            .body
            .first()
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned())
    }

    fn wait_readable(&self, timeout: Duration) -> Result<(), BusError> {
        let timeout = Timespec {
            tv_sec: timeout.as_secs() as _,
            tv_nsec: timeout.subsec_nanos() as _,
        };
        let mut fds = [PollFd::from_borrowed_fd(self.socket.as_fd(), PollFlags::IN)];
        match poll(&mut fds, Some(&timeout)) {
            Ok(_) | Err(Errno::INTR) => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    /// Reads whatever the socket has without blocking, and turns it into messages.
    pub fn read_available(&mut self) -> Result<(), BusError> {
        let mut buf = [0u8; 16 * 1024];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS))];
        loop {
            let mut control = RecvAncillaryBuffer::new(&mut space);
            let flags = RecvFlags::DONTWAIT | RecvFlags::CMSG_CLOEXEC;
            let received = match recvmsg(
                &self.socket,
                &mut [IoSliceMut::new(&mut buf)],
                &mut control,
                flags,
            ) {
                Ok(received) => received,
                Err(Errno::AGAIN) => break,
                Err(Errno::INTR) => continue,
                Err(err) => return Err(err.into()),
            };
            if received.bytes == 0 {
                // Messages that arrived before the other side closed are still theirs.
                self.take_whole_messages()?;
                return Err(BusError::Io(io::ErrorKind::UnexpectedEof.into()));
            }
            if received.flags.contains(ReturnFlags::CTRUNC) {
                warn!("the bus sent more file descriptors than fit; some were lost");
            }
            self.read_buf.extend_from_slice(&buf[..received.bytes]);
            for message in control.drain() {
                if let RecvAncillaryMessage::ScmRights(fds) = message {
                    self.read_fds.extend(fds);
                }
            }
        }
        self.take_whole_messages()
    }

    fn take_whole_messages(&mut self) -> Result<(), BusError> {
        while let Some(len) = Message::len_in(&self.read_buf)? {
            if self.read_buf.len() < len {
                break;
            }
            let bytes: Vec<u8> = self.read_buf.drain(..len).collect();
            match Message::decode(&bytes, &mut self.read_fds) {
                Ok(message) => self.incoming.push_back(message),
                // The length was readable, so the stream stays in step; only this one is lost.
                Err(err) => warn!("dropping a D-Bus message: {err}"),
            }
        }
        Ok(())
    }
}

/// Reads one line of the authentication exchange, byte by byte so that nothing after it is read.
fn read_auth_line(socket: &mut UnixStream) -> Result<String, BusError> {
    let mut line = Vec::new();
    let mut byte = [0u8];
    while !line.ends_with(b"\r\n") {
        if line.len() > 4096 {
            return Err(BusError::Auth("the bus sent an overlong line".to_owned()));
        }
        if socket.read(&mut byte)? == 0 {
            return Err(BusError::Io(io::ErrorKind::UnexpectedEof.into()));
        }
        line.push(byte[0]);
    }
    line.truncate(line.len() - 2);
    String::from_utf8(line).map_err(|_| BusError::Auth("the bus sent non-UTF-8".to_owned()))
}

/// The socket path in a D-Bus address like `unix:path=/run/dbus/system_bus_socket`.
fn unix_path(address: &str) -> Option<PathBuf> {
    address.split(';').find_map(|entry| {
        let options = entry.strip_prefix("unix:")?;
        let path = options.split(',').find_map(|kv| kv.strip_prefix("path="))?;
        Some(PathBuf::from(unescape(path)?))
    })
}

/// Undoes the `%xx` escaping that D-Bus addresses use.
fn unescape(value: &str) -> Option<String> {
    let mut out = Vec::new();
    let mut bytes = value.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let hex = [bytes.next()?, bytes.next()?];
            out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            out.push(b);
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use std::net::Shutdown;
    use std::process::Command;

    use smithay::reexports::rustix::io::{fcntl_setfd, FdFlags};

    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(
            unix_path("unix:path=/run/dbus/system_bus_socket"),
            Some(PathBuf::from("/run/dbus/system_bus_socket"))
        );
        assert_eq!(
            unix_path("tcp:host=x;unix:guid=1,path=/tmp/a%20b"),
            Some(PathBuf::from("/tmp/a b"))
        );
        assert_eq!(unix_path("unix:abstract=/tmp/x"), None);
    }

    #[test]
    fn keeps_messages_that_arrive_before_the_close() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let mut conn = Connection::from_parts(ConnectionParts {
            socket: ours.into(),
            unique_name: ":1.1".to_owned(),
            next_serial: 1,
            unread: Vec::new(),
            unread_fds: Vec::new(),
        })
        .unwrap();

        let mut message = Message::signal("/", "a.b", "C", vec![]);
        message.serial = 1;
        (&theirs).write_all(&message.encode()).unwrap();
        // Dropping it isn't enough: a process that another test is starting holds a copy of every
        // socket until its exec, which keeps this one open.
        theirs.shutdown(Shutdown::Both).unwrap();

        assert!(conn.read_available().is_err());
        let message = conn
            .pop_incoming()
            .expect("the message sent before the close is kept");
        assert!(message.is_signal("a.b", "C"));
    }

    const PARTS_VAR: &str = "BENTO_TEST_BUS_PARTS";

    /// Hands a live system bus connection to a new process image, which carries on with it.
    #[test]
    #[ignore = "talks to the system bus"]
    fn connection_carries_on_in_a_new_process() {
        if let Ok(parts) = env::var(PARTS_VAR) {
            return carry_on(&parts);
        }

        let mut conn = Connection::system().unwrap();
        let name = conn.unique_name().to_owned();
        assert!(name.starts_with(':'), "unique name {name:?}");
        assert_eq!(conn.name_owner(&name).unwrap(), name);

        let parts = conn.into_parts();
        assert!(parts.unread_fds.is_empty());
        fcntl_setfd(&parts.socket, FdFlags::empty()).unwrap();
        let fd = std::os::fd::AsRawFd::as_raw_fd(&parts.socket);
        let unread: String = parts.unread.iter().map(|b| format!("{b:02x}")).collect();
        let value = format!("{fd} {} {} {unread}", parts.unique_name, parts.next_serial);

        let output = Command::new(env::current_exe().unwrap())
            .args(["--exact", "--ignored", "--nocapture"])
            .arg("backend::logind::bus::tests::connection_carries_on_in_a_new_process")
            .env(PARTS_VAR, value)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "the new process failed:\n{stdout}\n{stderr}"
        );
    }

    fn carry_on(parts: &str) {
        let mut fields = parts.split(' ');
        let fd: i32 = fields.next().unwrap().parse().unwrap();
        let unique_name = fields.next().unwrap().to_owned();
        let next_serial = fields.next().unwrap().parse().unwrap();
        let hex = fields.next().unwrap_or_default();
        let unread = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        // SAFETY: the parent cleared close-on-exec on this socket for us.
        let socket = unsafe { <OwnedFd as std::os::fd::FromRawFd>::from_raw_fd(fd) };

        let mut conn = Connection::from_parts(ConnectionParts {
            socket,
            unique_name: unique_name.clone(),
            next_serial,
            unread,
            unread_fds: Vec::new(),
        })
        .unwrap();
        // The bus still sees the same peer: no new Hello, no new name.
        assert_eq!(conn.name_owner(&unique_name).unwrap(), unique_name);
        // The NameAcquired signal that arrived before the handover was carried over too.
        let acquired = std::iter::from_fn(|| conn.pop_incoming())
            .any(|m| m.is_signal(BUS_NAME, "NameAcquired"));
        assert!(acquired, "NameAcquired wasn't carried over");
        eprintln!("carried on as {unique_name} in pid {}", std::process::id());
    }
}
