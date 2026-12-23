//! Tests against a fake logind that plays the bus as well, so that they need neither a system
//! bus nor a session to take control of.

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use calloop::EventLoop;

use super::wire::NO_REPLY_EXPECTED;
use super::*;

const SESSION_PATH: &str = "/org/freedesktop/login1/session/_31";
const SEAT_PATH: &str = "/org/freedesktop/login1/seat/seat0";
const LOGIND_NAME: &str = ":1.0";
const BUS_NAME: &str = "org.freedesktop.DBus";
/// A character device every system has, which the fake hands out for every TakeDevice.
const DEVICE: &str = "/dev/null";

struct FakeLogind {
    path: PathBuf,
    /// Members of every method call received, in order.
    calls: Arc<Mutex<Vec<String>>>,
    signals: Sender<Message>,
}

impl FakeLogind {
    fn start() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("bento-fake-logind-{}-{n}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();

        let calls = Arc::new(Mutex::new(Vec::new()));
        let (signals, signals_rx) = channel();
        let calls_ = calls.clone();
        thread::spawn(move || serve(listener, calls_, signals_rx));
        Self {
            path,
            calls,
            signals,
        }
    }

    fn connect(&self) -> Connection {
        Connection::connect(&self.path).unwrap()
    }

    fn count(&self, member: &str) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|m| *m == member)
            .count()
    }

    /// The device calls received, in order.
    fn device_calls(&self) -> Vec<String> {
        let calls = self.calls.lock().unwrap();
        calls
            .iter()
            .filter(|m| m.ends_with("Device"))
            .cloned()
            .collect()
    }

    /// Waits until logind has received `member` `n` times.
    fn wait_for(&self, member: &str, n: usize) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if self.count(member) >= n {
                return true;
            }
            thread::sleep(Duration::from_millis(5));
        }
        false
    }

    /// Sends a session signal from logind, or from `sender`.
    fn signal(&self, sender: &str, interface: &str, member: &str, body: Vec<Value>) {
        let mut signal = Message::signal(SESSION_PATH, interface, member, body);
        signal.sender = Some(sender.to_owned());
        self.signals.send(signal).unwrap();
    }

    fn pause_device(&self, sender: &str, kind: &str) {
        let body = vec![Value::U32(1), Value::U32(3), Value::Str(kind.to_owned())];
        self.signal(sender, SESSION, "PauseDevice", body);
    }

    fn set_active(&self, active: bool) {
        let changed = Value::Array(
            "{sv}".to_owned(),
            vec![Value::DictEntry(
                Box::new(Value::Str("Active".to_owned())),
                Box::new(Value::Variant(Box::new(Value::Bool(active)))),
            )],
        );
        let invalidated = Value::Array("s".to_owned(), vec![]);
        let body = vec![Value::Str(SESSION.to_owned()), changed, invalidated];
        self.signal(LOGIND_NAME, PROPERTIES, "PropertiesChanged", body);
    }
}

impl Drop for FakeLogind {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Serves one client connection until every process holding it has let go.
fn serve(listener: UnixListener, calls: Arc<Mutex<Vec<String>>>, signals: Receiver<Message>) {
    let (mut stream, _) = listener.accept().unwrap();
    authenticate(&mut stream);
    let mut conn = Connection::from_parts(ConnectionParts {
        socket: stream.into(),
        unique_name: BUS_NAME.to_owned(),
        next_serial: 1,
        unread: Vec::new(),
        unread_fds: Vec::new(),
    })
    .unwrap();

    loop {
        let read = conn.read_available();
        while let Some(call) = conn.pop_incoming() {
            calls
                .lock()
                .unwrap()
                .push(call.member.clone().unwrap_or_default());
            if let Some(mut reply) = answer(&call) {
                // The client may be gone already.
                let _ = conn.send(&mut reply);
            }
        }
        if read.is_err() {
            return;
        }
        while let Ok(mut signal) = signals.try_recv() {
            conn.send(&mut signal).unwrap();
        }
        thread::sleep(Duration::from_millis(2));
    }
}

fn authenticate(stream: &mut UnixStream) {
    let mut nul = [0u8];
    stream.read_exact(&mut nul).unwrap();
    assert_eq!(nul, [0], "a client starts with a nul byte");
    loop {
        let mut line = Vec::new();
        let mut byte = [0u8];
        while !line.ends_with(b"\r\n") {
            stream.read_exact(&mut byte).unwrap();
            line.push(byte[0]);
        }
        let line = String::from_utf8(line).unwrap();
        match line.trim_end() {
            "BEGIN" => return,
            "NEGOTIATE_UNIX_FD" => stream.write_all(b"AGREE_UNIX_FD\r\n").unwrap(),
            auth if auth.starts_with("AUTH EXTERNAL ") => stream
                .write_all(b"OK 0123456789abcdef0123456789abcdef\r\n")
                .unwrap(),
            other => panic!("unexpected authentication line {other:?}"),
        }
    }
}

fn answer(call: &Message) -> Option<Message> {
    if call.flags & NO_REPLY_EXPECTED != 0 {
        return None;
    }
    let mut fds = Vec::new();
    let (sender, body) = match call.member.as_deref()? {
        "Hello" => (BUS_NAME, vec![Value::Str(":1.1".to_owned())]),
        "AddMatch" => (BUS_NAME, vec![]),
        "GetNameOwner" => (BUS_NAME, vec![Value::Str(LOGIND_NAME.to_owned())]),
        "GetSession" | "GetSessionByPID" => (
            LOGIND_NAME,
            vec![Value::ObjectPath(SESSION_PATH.to_owned())],
        ),
        "Get" => {
            let value = match call.body.get(1).and_then(Value::as_str) {
                Some("Seat") => Value::Struct(vec![
                    Value::Str("seat0".to_owned()),
                    Value::ObjectPath(SEAT_PATH.to_owned()),
                ]),
                Some("Active") => Value::Bool(true),
                other => panic!("unexpected property {other:?}"),
            };
            (LOGIND_NAME, vec![Value::Variant(Box::new(value))])
        }
        "TakeDevice" => {
            fds.push(std::fs::File::open(DEVICE).unwrap().into());
            (LOGIND_NAME, vec![Value::Fd(0), Value::Bool(false)])
        }
        _ => (LOGIND_NAME, vec![]),
    };
    let mut reply = Message::method_return(call, body);
    reply.sender = Some(sender.to_owned());
    reply.fds = fds;
    Some(reply)
}

/// Dispatches `event_loop` until `done` says so, or five seconds pass.
fn dispatch_until(
    event_loop: &mut EventLoop<'static, Vec<SessionEvent>>,
    events: &mut Vec<SessionEvent>,
    done: impl Fn(&[SessionEvent]) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done(events) && Instant::now() < deadline {
        event_loop
            .dispatch(Some(Duration::from_millis(10)), events)
            .unwrap();
    }
}

fn event_loop_with(notifier: LogindSessionNotifier) -> EventLoop<'static, Vec<SessionEvent>> {
    let event_loop = EventLoop::try_new().unwrap();
    event_loop
        .handle()
        .insert_source(notifier, |event, _, events: &mut Vec<SessionEvent>| {
            events.push(event)
        })
        .unwrap();
    event_loop
}

#[test]
fn takes_control_and_follows_logind() {
    let logind = FakeLogind::start();
    let (mut session, notifier) = LogindSession::take_control(logind.connect()).unwrap();
    assert_eq!(logind.count("TakeControl"), 1);
    assert!(session.is_active());
    assert_eq!(session.seat(), "seat0");

    let fd = session.open(Path::new(DEVICE), OFlags::empty()).unwrap();
    assert_eq!(logind.count("TakeDevice"), 1);

    let mut event_loop = event_loop_with(notifier);
    let mut events = Vec::new();

    // Only logind can pause the session.
    logind.pause_device(":1.9", "pause");
    // logind pausing a device pauses the session, and bento confirms once it has paused.
    logind.pause_device(LOGIND_NAME, "pause");
    dispatch_until(&mut event_loop, &mut events, |e| !e.is_empty());
    assert!(
        matches!(events[..], [SessionEvent::PauseSession]),
        "{events:?}"
    );
    assert!(logind.wait_for("PauseDeviceComplete", 1));
    assert!(!session.is_active());

    logind.set_active(true);
    dispatch_until(&mut event_loop, &mut events, |e| e.len() == 2);
    assert!(
        matches!(events[..], [_, SessionEvent::ActivateSession]),
        "{events:?}"
    );
    assert!(session.is_active());

    session.close(fd).unwrap();
    assert_eq!(logind.count("ReleaseDevice"), 1);

    drop(event_loop);
    assert!(logind.wait_for("ReleaseControl", 1));
}

const INHERITED_VAR: &str = "BENTO_TEST_INHERITED_SESSION";

/// Hands the session to a new process image, which carries on with it the way an updated bento
/// would after an exec.
#[test]
fn hands_the_session_to_a_new_process() {
    if let Ok(inherited) = env::var(INHERITED_VAR) {
        return carry_on(&inherited);
    }

    let logind = FakeLogind::start();
    let (mut session, notifier) = LogindSession::take_control(logind.connect()).unwrap();
    let old_fd = session.open(Path::new(DEVICE), OFlags::empty()).unwrap();
    // Marks this image's open file, which the new image inherits, so that it can tell it from a
    // fresh one.
    rustix::fs::fcntl_setfl(&old_fd, OFlags::NONBLOCK).unwrap();

    let handover = session.hand_over().unwrap();
    // This image's session is done, and letting go of it mustn't release control.
    drop(notifier);
    assert!(matches!(
        session.open(Path::new(DEVICE), OFlags::empty()),
        Err(Error::SessionLost)
    ));
    // logind pauses a device during the exec; the new image has to confirm it.
    logind.pause_device(LOGIND_NAME, "pause");

    let inherited = handover.into_inherited();
    inherited.survive_exec().unwrap();
    let inherited = serde_json::to_string(&inherited).unwrap();
    let output = Command::new(env::current_exe().unwrap())
        .args(["--exact", "--nocapture"])
        .arg("backend::logind::tests::hands_the_session_to_a_new_process")
        .env(INHERITED_VAR, inherited)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "the new process failed:\n{stdout}\n{stderr}"
    );
    drop(old_fd);

    // The new image didn't take control again, and answered the pause.
    assert_eq!(logind.count("TakeControl"), 1);
    assert!(logind.wait_for("PauseDeviceComplete", 1));
    // It gave the device back and took it afresh: the old image's file still holds what that
    // image made with it, like a DRM file's framebuffers.
    assert_eq!(
        logind.device_calls(),
        ["TakeDevice", "ReleaseDevice", "TakeDevice"]
    );
    // Control was released once, by the new image when it finished.
    assert!(logind.wait_for("ReleaseControl", 1));
    thread::sleep(Duration::from_millis(50));
    assert_eq!(logind.count("ReleaseControl"), 1);
}

fn carry_on(inherited: &str) {
    let inherited: InheritedSession = serde_json::from_str(inherited).unwrap();
    // SAFETY: the parent made these descriptors survive into this process for us.
    let handover = unsafe { inherited.into_handover() }.unwrap();
    let (mut session, notifier) = LogindSession::resume(handover).unwrap();
    assert!(session.is_active());

    let fd = session.open(Path::new(DEVICE), OFlags::empty()).unwrap();
    let flags = rustix::fs::fcntl_getfl(&fd).unwrap();
    assert!(
        !flags.contains(OFlags::NONBLOCK),
        "the new image got the old image's file back"
    );
    session.release_unclaimed_devices().unwrap();

    let mut event_loop = event_loop_with(notifier);
    let mut events = Vec::new();
    dispatch_until(&mut event_loop, &mut events, |e| !e.is_empty());
    assert!(
        matches!(events[..], [SessionEvent::PauseSession]),
        "{events:?}"
    );
    drop(fd);
}

/// A handover that doesn't happen gives the session back, working as before.
#[test]
fn takes_the_session_back() {
    let logind = FakeLogind::start();
    let (mut session, notifier) = LogindSession::take_control(logind.connect()).unwrap();
    let fd = session.open(Path::new(DEVICE), OFlags::empty()).unwrap();

    let handover = session.hand_over().unwrap();
    assert!(matches!(
        session.open(Path::new(DEVICE), OFlags::empty()),
        Err(Error::SessionLost)
    ));
    // What logind sends meanwhile waits for the session to come back.
    logind.pause_device(LOGIND_NAME, "pause");
    // As a restart that's called off does it: recorded for the exec, then taken back.
    let inherited = handover.into_inherited();
    // SAFETY: the descriptors were recorded just above, and nothing else owns them.
    let handover = unsafe { inherited.into_handover() }.unwrap();
    session.take_back(handover).unwrap();

    let mut event_loop = event_loop_with(notifier);
    let mut events = Vec::new();
    dispatch_until(&mut event_loop, &mut events, |e| !e.is_empty());
    assert!(
        matches!(events[..], [SessionEvent::PauseSession]),
        "{events:?}"
    );
    assert!(logind.wait_for("PauseDeviceComplete", 1));

    // The device this image had open is still its own, and it takes others as before.
    session.close(fd).unwrap();
    let _other = session.open(Path::new(DEVICE), OFlags::empty()).unwrap();
    assert_eq!(
        logind.device_calls(),
        ["TakeDevice", "ReleaseDevice", "TakeDevice"]
    );
    assert_eq!(logind.count("TakeControl"), 1);
    drop(event_loop);
    assert!(logind.wait_for("ReleaseControl", 1));
}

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
