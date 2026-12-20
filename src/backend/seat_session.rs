//! The session bento's TTY backend runs in.
//!
//! Where logind runs, bento takes the session from logind itself ([`LogindSession`]), so that it
//! owns the connection behind it. Elsewhere, such as on seatd systems, it uses libseat.

use std::fmt;
use std::os::fd::OwnedFd;
use std::path::Path;

use calloop::{EventSource, Poll, PostAction, Readiness, Token, TokenFactory};
use smithay::backend::session::libseat::{self, LibSeatSession, LibSeatSessionNotifier};
use smithay::backend::session::{AsErrno, Event as SessionEvent, Session};
use smithay::reexports::rustix::fs::OFlags;

use super::logind::{self, LogindSession, LogindSessionNotifier, SessionHandover};

#[derive(Debug, Clone)]
pub enum SeatSession {
    Logind(LogindSession),
    LibSeat(LibSeatSession),
}

#[derive(Debug)]
pub enum SeatSessionNotifier {
    Logind(LogindSessionNotifier),
    LibSeat(LibSeatSessionNotifier),
}

#[derive(Debug)]
pub enum SeatSessionError {
    Logind(logind::Error),
    LibSeat(libseat::Error),
}

impl fmt::Display for SeatSessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SeatSessionError::Logind(err) => err.fmt(f),
            SeatSessionError::LibSeat(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for SeatSessionError {}

impl AsErrno for SeatSessionError {
    fn as_errno(&self) -> Option<i32> {
        match self {
            SeatSessionError::Logind(err) => err.as_errno(),
            SeatSessionError::LibSeat(err) => err.as_errno(),
        }
    }
}

impl SeatSession {
    pub fn new() -> Result<(Self, SeatSessionNotifier), libseat::Error> {
        match LogindSession::new() {
            Ok((session, notifier)) => Ok((
                SeatSession::Logind(session),
                SeatSessionNotifier::Logind(notifier),
            )),
            Err(err) => {
                info!("couldn't take the session from logind, using libseat: {err}");
                let (session, notifier) = LibSeatSession::new()?;
                Ok((
                    SeatSession::LibSeat(session),
                    SeatSessionNotifier::LibSeat(notifier),
                ))
            }
        }
    }

    /// Carries on with a session that the previous image handed over.
    pub fn resume(handover: SessionHandover) -> Result<(Self, SeatSessionNotifier), logind::Error> {
        let (session, notifier) = LogindSession::resume(handover)?;
        Ok((
            SeatSession::Logind(session),
            SeatSessionNotifier::Logind(notifier),
        ))
    }

    /// bento's own logind session, the only kind that can be handed over.
    pub fn as_logind(&self) -> Option<&LogindSession> {
        match self {
            SeatSession::Logind(session) => Some(session),
            SeatSession::LibSeat(_) => None,
        }
    }

    /// Gives back the devices the previous image handed over that this one didn't open again.
    pub fn release_unclaimed_devices(&self) {
        if let Some(session) = self.as_logind() {
            if let Err(err) = session.release_unclaimed_devices() {
                warn!("error releasing unclaimed devices: {err}");
            }
        }
    }
}

impl Session for SeatSession {
    type Error = SeatSessionError;

    fn open(&mut self, path: &Path, flags: OFlags) -> Result<OwnedFd, Self::Error> {
        match self {
            SeatSession::Logind(s) => s.open(path, flags).map_err(SeatSessionError::Logind),
            SeatSession::LibSeat(s) => s.open(path, flags).map_err(SeatSessionError::LibSeat),
        }
    }

    fn close(&mut self, fd: OwnedFd) -> Result<(), Self::Error> {
        match self {
            SeatSession::Logind(s) => s.close(fd).map_err(SeatSessionError::Logind),
            SeatSession::LibSeat(s) => s.close(fd).map_err(SeatSessionError::LibSeat),
        }
    }

    fn change_vt(&mut self, vt: i32) -> Result<(), Self::Error> {
        match self {
            SeatSession::Logind(s) => s.change_vt(vt).map_err(SeatSessionError::Logind),
            SeatSession::LibSeat(s) => s.change_vt(vt).map_err(SeatSessionError::LibSeat),
        }
    }

    fn is_active(&self) -> bool {
        match self {
            SeatSession::Logind(s) => s.is_active(),
            SeatSession::LibSeat(s) => s.is_active(),
        }
    }

    fn seat(&self) -> String {
        match self {
            SeatSession::Logind(s) => s.seat(),
            SeatSession::LibSeat(s) => s.seat(),
        }
    }
}

impl EventSource for SeatSessionNotifier {
    type Event = SessionEvent;
    type Metadata = ();
    type Ret = ();
    type Error = SeatSessionError;

    fn process_events<F>(
        &mut self,
        readiness: Readiness,
        token: Token,
        callback: F,
    ) -> Result<PostAction, Self::Error>
    where
        F: FnMut(SessionEvent, &mut ()),
    {
        match self {
            SeatSessionNotifier::Logind(n) => n
                .process_events(readiness, token, callback)
                .map_err(SeatSessionError::Logind),
            SeatSessionNotifier::LibSeat(n) => n
                .process_events(readiness, token, callback)
                .map_err(SeatSessionError::LibSeat),
        }
    }

    fn register(&mut self, poll: &mut Poll, factory: &mut TokenFactory) -> calloop::Result<()> {
        match self {
            SeatSessionNotifier::Logind(n) => n.register(poll, factory),
            SeatSessionNotifier::LibSeat(n) => n.register(poll, factory),
        }
    }

    fn reregister(&mut self, poll: &mut Poll, factory: &mut TokenFactory) -> calloop::Result<()> {
        match self {
            SeatSessionNotifier::Logind(n) => n.reregister(poll, factory),
            SeatSessionNotifier::LibSeat(n) => n.reregister(poll, factory),
        }
    }

    fn unregister(&mut self, poll: &mut Poll) -> calloop::Result<()> {
        match self {
            SeatSessionNotifier::Logind(n) => n.unregister(poll),
            SeatSessionNotifier::LibSeat(n) => n.unregister(poll),
        }
    }
}
