//! Updating bento in place: the running image hands over what should outlive it and execs another
//! build of bento, which carries on with it.
//!
//! So far that's the logind session, so the screen and input stay with bento throughout and the
//! VT never drops to text mode. Apps don't survive an update yet: their connections close with the
//! old image.
//!
//! The handover travels as JSON in a memfd, named by `BENTO_HANDOVER_FD`. The previous image's
//! binary stays open under `BENTO_HANDOVER_PREVIOUS_EXE`: when the new build panics, it hands
//! everything back to the previous one instead of ending the session. An image that is itself a
//! fall-back has nothing to fall back to, so two broken builds can't bounce between each other.

use std::cell::RefCell;
use std::ffi::{c_char, CString, OsString};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread::{self, ThreadId};
use std::{env, process};

use anyhow::{ensure, Context};
use bento_ipc::socket::SOCKET_PATH_ENV;
use serde::{Deserialize, Serialize};
use smithay::reexports::rustix::fs::{memfd_create, open, MemfdFlags, Mode, OFlags};
use smithay::reexports::rustix::io::{fcntl_getfd, fcntl_setfd, FdFlags};

use crate::backend::logind::{InheritedSession, LogindSession, SessionHandover};
use crate::backend::Backend;
use crate::niri::State;
use crate::utils::spawning::restore_nofile_rlimit;

/// The handover format this build reads and writes. A build only takes over from one with the
/// same version.
pub const VERSION: u32 = 1;

const FD_VAR: &str = "BENTO_HANDOVER_FD";
const PREVIOUS_EXE_VAR: &str = "BENTO_HANDOVER_PREVIOUS_EXE";

#[derive(Debug, Serialize, Deserialize)]
struct Handover {
    version: u32,
    session: Option<InheritedSession>,
}

/// The command line and environment bento started with, before it changed its own.
struct Startup {
    args: Vec<OsString>,
    env: Vec<(OsString, OsString)>,
}

static STARTUP: OnceLock<Startup> = OnceLock::new();
/// Whether this image carries on from one that handed over to it.
static RESUMED: AtomicBool = AtomicBool::new(false);
/// The session the previous image handed over, until the TTY backend takes it.
static RECEIVED_SESSION: Mutex<Option<SessionHandover>> = Mutex::new(None);
/// The previous image's binary, to fall back to.
static PREVIOUS_EXE: Mutex<Option<OwnedFd>> = Mutex::new(None);
/// The thread bento runs on, the only one whose panics end it.
static MAIN_THREAD: OnceLock<ThreadId> = OnceLock::new();

thread_local! {
    /// The session this image runs, for handing it back after a panic.
    static LIVE_SESSION: RefCell<Option<LogindSession>> = const { RefCell::new(None) };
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
        Ok(handover) => handover,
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
    info!("carrying on from the previous bento");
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
        if let Err(err) = self.check_restart(Path::new(&binary)) {
            warn!("not restarting as {binary}: {err:#}");
            return;
        }
        // Once this action returns, so that whoever asked hears back first.
        self.niri
            .event_loop
            .insert_idle(move |state| state.restart_now(&binary));
    }

    fn check_restart(&self, binary: &Path) -> anyhow::Result<()> {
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

        let output = Command::new(binary)
            .arg("handover-version")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .context("error running it")?;
        let theirs = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        // Builds from before restarting existed, and other programs, fail or print nothing.
        let theirs = Some(theirs).filter(|v| output.status.success() && !v.is_empty());
        ensure!(
            theirs.as_deref() == Some(VERSION.to_string().as_str()),
            "it can't take over from this build: this build hands over version {VERSION}, and it \
             takes {}",
            theirs.as_deref().unwrap_or("none")
        );
        Ok(())
    }

    fn restart_now(&mut self, binary: &str) {
        // Hand the session over first: if that fails, nothing has changed yet.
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
        info!("restarting as {binary}");

        // Clear what would stand in the new image's way: the IPC socket is named after bento's
        // pid, which the exec keeps, X11's lock files would push it to another display, and a
        // second bento-services would fight this one for its names.
        self.niri.ipc_server = None;
        self.niri.satellite = None;
        self.niri.stop_data_program();

        let memfd = match write_handover(session) {
            Ok(memfd) => memfd,
            Err(err) => {
                error!("error writing the handover: {err:#}");
                process::exit(1);
            }
        };
        let this_exe = open(
            "/proc/self/exe",
            OFlags::PATH | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok();

        let err = exec(Target::Path(Path::new(binary)), &memfd, this_exe.as_ref());
        error!("error starting {binary}: {err}");
        // The session is handed over and the IPC is gone: carry on as this build instead.
        if let Some(this_exe) = &this_exe {
            let err = exec(Target::Fd(this_exe), &memfd, None);
            error!("error starting this build again: {err}");
        }
        process::exit(1);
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

fn write_handover(session: Option<SessionHandover>) -> anyhow::Result<OwnedFd> {
    let session = session.map(SessionHandover::into_inherited).transpose()?;
    let json = serde_json::to_vec(&Handover {
        version: VERSION,
        session,
    })?;
    let mut file = File::from(memfd_create("bento-handover", MemfdFlags::CLOEXEC)?);
    file.write_all(&json)?;
    file.seek(SeekFrom::Start(0))?;
    Ok(file.into())
}

fn read_handover(memfd: &OwnedFd) -> anyhow::Result<Handover> {
    let mut file = File::from(memfd.try_clone()?);
    let mut json = String::new();
    file.read_to_string(&mut json)?;
    // Back to the start, for handing it on as it is.
    file.seek(SeekFrom::Start(0))?;
    let handover: Handover = serde_json::from_str(&json)?;
    ensure!(
        handover.version == VERSION,
        "it's version {}, and this build reads version {VERSION}",
        handover.version
    );
    Ok(handover)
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
    match write_handover(session) {
        Ok(memfd) => {
            let err = exec(Target::Fd(&exe), &memfd, None);
            error!("error handing back to the previous bento: {err}");
        }
        Err(err) => error!("error writing the handover: {err:#}"),
    }
}

/// Removes the IPC socket and the X11 lock files this image made, which would stand in the next
/// image's way. A planned restart drops their owners instead; after a panic, they're found from
/// the environment, and checked to be this image's own.
fn remove_files_named_for_this_image() {
    let pid = process::id();
    if let Some(path) = env::var_os(SOCKET_PATH_ENV) {
        let name = Path::new(&path).file_name().unwrap_or_default();
        if name.to_string_lossy().ends_with(&format!(".{pid}.sock")) {
            let _ = fs::remove_file(&path);
        }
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
    use super::*;

    #[test]
    fn handover_round_trip() {
        let memfd = write_handover(None).unwrap();
        let handover = read_handover(&memfd).unwrap();
        assert_eq!(handover.version, VERSION);
        assert!(handover.session.is_none());
        // Reading leaves it as it was, for handing it on.
        assert_eq!(read_handover(&memfd).unwrap().version, VERSION);
    }

    #[test]
    fn refuses_other_versions() {
        let json = serde_json::to_vec(&Handover {
            version: VERSION + 1,
            session: None,
        })
        .unwrap();
        let mut file = File::from(memfd_create("test", MemfdFlags::CLOEXEC).unwrap());
        file.write_all(&json).unwrap();
        file.seek(SeekFrom::Start(0)).unwrap();
        assert!(read_handover(&file.into()).is_err());
    }
}
