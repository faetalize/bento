//! Authenticating the user when an app needs admin rights and polkit asks who's there.
//!
//! `bento-services` is polkit's authentication agent for the session: it says what polkit asks,
//! and tells polkit once it's done. The shell shows it, in its password prompt. bento itself
//! talks to polkit's helper, `polkit-agent-helper-1`, which runs the system's login (PAM) as root
//! and tells polkit who authenticated, so that what's typed goes from here to there and nowhere
//! else: not to the data program, nor to the shell's scripts, and it's never logged or kept.

use std::collections::VecDeque;
use std::io::{BufRead as _, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::Child;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use smithay::reexports::calloop::channel;

use crate::niri::Niri;

/// How recently before it asks for something the login said something else for that to be about
/// what it asks, like an account that's locked. What it said earlier was something to do, like
/// touching a fingerprint reader, which is over by then.
const REMARK: Duration = Duration::from_secs(1);

/// Where polkit's helper is.
#[derive(Debug, Clone)]
struct Helper {
    /// Its socket, which starts it as root, since polkit 127.
    socket: PathBuf,
    /// The program itself, which is setuid root where there's no socket, in the places
    /// distributions have it.
    programs: Vec<PathBuf>,
}

impl Default for Helper {
    fn default() -> Self {
        let programs = [
            // NixOS's, whose others aren't setuid.
            "/run/wrappers/bin/polkit-agent-helper-1",
            "/usr/lib/polkit-1/polkit-agent-helper-1",
            "/usr/libexec/polkit-agent-helper-1",
            "/usr/lib/policykit-1/polkit-agent-helper-1",
        ];
        Self {
            socket: PathBuf::from("/run/polkit/agent-helper.socket"),
            programs: programs.map(PathBuf::from).to_vec(),
        }
    }
}

/// What the system's login says.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Said {
    /// It asks for something to be typed, `hidden` for one like a password.
    Asks {
        label: String,
        hidden: bool,
    },
    Info(String),
    Error(String),
    /// It's over, and whether they are who they say.
    Done(bool),
}

/// One go at authenticating someone. It's called off as it's dropped.
#[derive(Debug)]
struct Attempt {
    id: u64,
    link: Arc<Mutex<Link>>,
}

/// An attempt's connection to the helper, from when it's there.
#[derive(Default)]
struct Link {
    input: Option<Box<dyn Write + Send>>,
    socket: Option<UnixStream>,
    child: Option<Child>,
    called_off: bool,
}

impl std::fmt::Debug for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Link")
    }
}

impl Attempt {
    /// Starts authenticating `user`, for the request polkit knows as `cookie`, on a thread of its
    /// own: a helper that hangs never holds bento up.
    fn start(
        id: u64,
        helper: Helper,
        user: String,
        cookie: String,
        said: impl Fn(Said) + Send + 'static,
    ) -> Self {
        let link = Arc::new(Mutex::new(Link::default()));
        let link_ = link.clone();
        let run = move || {
            let done = match converse(&helper, &user, &cookie, &link_, &said) {
                Ok(done) => done,
                Err(err) => {
                    warn!("error talking to polkit's helper: {err}");
                    false
                }
            };
            said(Said::Done(done));
        };
        let thread = std::thread::Builder::new().name(String::from("Authentication"));
        if let Err(err) = thread.spawn(run) {
            warn!("error starting to authenticate: {err}");
        }
        Self { id, link }
    }

    /// Hands `text` to the login, for what it asked.
    fn answer(&self, mut text: String) {
        text.push('\n');
        if let Some(input) = &mut self.link.lock().unwrap().input {
            // If the helper went, its output ends too, which ends the attempt.
            let _ = input.write_all(text.as_bytes());
            let _ = input.flush();
        }
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        let mut link = self.link.lock().unwrap();
        link.called_off = true;
        link.input = None;
        if let Some(socket) = link.socket.take() {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
        if let Some(child) = &mut link.child {
            let _ = child.kill();
        }
    }
}

/// Talks to the helper until it's done, and says whether it authenticated `user`.
fn converse(
    helper: &Helper,
    user: &str,
    cookie: &str,
    link: &Mutex<Link>,
    said: &dyn Fn(Said),
) -> std::io::Result<bool> {
    // The helper reads a line for each.
    if [user, cookie].iter().any(|text| text.contains('\n')) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }

    let output: Box<dyn Read>;
    let mut input: Box<dyn Write + Send>;
    let mut socket = None;
    let mut child = None;
    match UnixStream::connect(&helper.socket) {
        Ok(stream) => {
            output = Box::new(stream.try_clone()?);
            input = Box::new(stream.try_clone()?);
            socket = Some(stream);
            input.write_all(format!("{user}\n{cookie}\n").as_bytes())?;
        }
        Err(_) => {
            let program = helper.programs.iter().find(|program| program.is_file());
            let program = program.ok_or_else(|| {
                let text = "polkit's helper, polkit-agent-helper-1, isn't there";
                std::io::Error::new(std::io::ErrorKind::NotFound, text)
            })?;
            let mut started = crate::utils::spawning::kept(program).arg(user).spawn()?;
            output = Box::new(started.stdout.take().unwrap());
            input = Box::new(started.stdin.take().unwrap());
            child = Some(started);
            // Through its input, so that no other program sees it among its arguments.
            input.write_all(format!("{cookie}\n").as_bytes())?;
        }
    }
    {
        let mut link = link.lock().unwrap();
        if link.called_off {
            // Dropping the socket or its input ends the helper.
            drop(input);
            if let Some(mut child) = child {
                let _ = child.kill();
                let _ = child.wait();
            }
            return Ok(false);
        }
        link.input = Some(input);
        link.socket = socket;
        link.child = child;
    }

    let done = listen(output, said);

    let child = {
        let mut link = link.lock().unwrap();
        link.input = None;
        link.socket = None;
        link.child.take()
    };
    if let Some(mut child) = child {
        // It told polkit before it said so, and has nothing left to do.
        let _ = child.kill();
        let _ = child.wait();
    }
    Ok(done)
}

/// Hears what the helper says until it's done, and says whether they're authenticated.
fn listen(output: impl Read, said: &dyn Fn(Said)) -> bool {
    let mut output = BufReader::new(output);
    let mut line = Vec::new();
    loop {
        line.clear();
        if !matches!(output.read_until(b'\n', &mut line), Ok(read) if read > 0) {
            return false;
        }
        match parse(&line) {
            Some(Said::Done(done)) => return done,
            Some(one) => said(one),
            None => {
                warn!("polkit's helper said something unknown");
                return false;
            }
        }
    }
}

/// What a line of the helper's says.
fn parse(line: &[u8]) -> Option<Said> {
    let line = unescaped(line.strip_suffix(b"\n").unwrap_or(line));
    let asks = |label: &str, hidden| Said::Asks {
        // PAM's end like "Password: ".
        label: label.trim().trim_end_matches([':', '：']).trim_end().into(),
        hidden,
    };
    let (kind, text) = line.split_once(' ').unwrap_or((&line, ""));
    Some(match kind {
        "PAM_PROMPT_ECHO_OFF" => asks(text, true),
        "PAM_PROMPT_ECHO_ON" => asks(text, false),
        "PAM_TEXT_INFO" => Said::Info(text.trim().into()),
        "PAM_ERROR_MSG" => Said::Error(text.trim().into()),
        "SUCCESS" => Said::Done(true),
        "FAILURE" => Said::Done(false),
        _ => return None,
    })
}

/// `text` with what GLib's `g_strescape` escaped in it as it was: every byte past ASCII too.
fn unescaped(text: &[u8]) -> String {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text;
    while let [first, after @ ..] = rest {
        rest = after;
        if *first != b'\\' {
            out.push(*first);
            continue;
        }
        let digits = rest
            .iter()
            .take(3)
            .take_while(|b| (b'0'..=b'7').contains(b));
        let digits = digits.count();
        if digits > 0 {
            let octal = |value: u32, digit: &u8| value * 8 + u32::from(digit - b'0');
            out.push(rest[..digits].iter().fold(0, octal) as u8);
            rest = &rest[digits..];
        } else if let [escaped, after @ ..] = rest {
            rest = after;
            out.push(match escaped {
                b'b' => 0x08,
                b'f' => 0x0c,
                b'n' => b'\n',
                b'r' => b'\r',
                b't' => b'\t',
                b'v' => 0x0b,
                other => *other,
            });
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Something polkit asks someone to authenticate for.
#[derive(Debug, Clone)]
struct Request {
    /// The data program's number for it.
    id: u64,
    /// polkit's own name for it, which only its helper needs.
    cookie: String,
    message: String,
    action: String,
    /// Who can, as `{ id, name, picture }`, `id` being their login.
    users: Vec<Value>,
    /// Who's asked, by their login.
    user: String,
}

/// What the person is to do now.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Ask {
    Type {
        label: String,
        hidden: bool,
    },
    /// Something other than typing, as the login words it.
    Wait(String),
    /// It ended without asking anything, and would again if it started over by itself.
    Retry,
}

/// What's asked of the user, and where it's at.
#[derive(Default)]
pub struct Authentication {
    /// What polkit asks, one at a time, the first being the one that's shown.
    requests: VecDeque<Request>,
    attempt: Option<Attempt>,
    attempts: u64,
    ask: Option<Ask>,
    /// What the login said last that isn't something to do, and when.
    info: Option<(String, Instant)>,
    errors: Vec<String>,
    /// Whether the login went on since `errors`, so that another replaces them.
    went_on: bool,
    /// Whether anything was answered in this attempt.
    answered: bool,
    /// Whether what was answered last was hidden, like a password.
    answered_hidden: bool,
    checking: bool,
    /// How many answers were checked, for the shell to empty its field after each.
    turn: u64,
    helper: Helper,
    /// Where attempts say what they hear, with which they are.
    sender: Option<channel::Sender<(u64, Said)>>,
    /// The requests that ended and whether they authenticated, for the data program to tell
    /// polkit.
    ended: Vec<(u64, bool)>,
    /// What the shell was told last.
    told: Option<Value>,
    /// Whether the data program was told that the shell has a prompt.
    pub prompts: bool,
}

impl Authentication {
    /// polkit asks for someone to authenticate, as the data program says it.
    fn request(&mut self, data: &Value) {
        let text = |key: &str| data[key].as_str().unwrap_or_default().to_owned();
        let Some(id) = data["id"].as_u64() else {
            return;
        };
        let request = Request {
            id,
            cookie: text("cookie"),
            message: text("message"),
            action: text("action"),
            users: data["users"].as_array().cloned().unwrap_or_default(),
            user: text("user"),
        };
        self.requests.push_back(request);
        if self.requests.len() == 1 {
            self.start_over();
        }
    }

    /// Request `id` is over for polkit, as when the app that asked gave up.
    fn gone(&mut self, id: u64) {
        let front = self.requests.front().is_some_and(|front| front.id == id);
        self.requests.retain(|request| request.id != id);
        if front {
            self.start_over();
        }
    }

    /// Every request is over, as when the data program ended.
    fn clear(&mut self) {
        self.requests.clear();
        self.start_over();
    }

    /// Ends the request that's shown and goes on to the next.
    fn end(&mut self, authenticated: bool) {
        if let Some(request) = self.requests.pop_front() {
            self.ended.push((request.id, authenticated));
            self.start_over();
        }
    }

    /// Asks for the first request, or someone else for it, from the start.
    fn start_over(&mut self) {
        self.errors.clear();
        self.turn += 1;
        self.start();
    }

    fn start(&mut self) {
        self.attempt = None;
        self.ask = None;
        self.info = None;
        self.answered = false;
        self.checking = false;
        let (Some(request), Some(sender)) = (self.requests.front(), &self.sender) else {
            return;
        };
        self.attempts += 1;
        let (id, sender) = (self.attempts, sender.clone());
        let (user, cookie) = (request.user.clone(), request.cookie.clone());
        let said = move |said| {
            let _ = sender.send((id, said));
        };
        self.attempt = Some(Attempt::start(id, self.helper.clone(), user, cookie, said));
    }

    /// Attempt `id` heard the login say something.
    fn heard(&mut self, id: u64, said: Said) {
        if self.attempt.as_ref().is_none_or(|attempt| attempt.id != id) {
            return;
        }
        if !matches!(said, Said::Error(_)) {
            self.went_on = true;
        }
        match said {
            Said::Asks { label, hidden } => {
                self.checked();
                self.info.take_if(|(_, at)| at.elapsed() > REMARK);
                self.ask = Some(Ask::Type { label, hidden });
            }
            Said::Info(text) => {
                self.checked();
                self.ask = Some(Ask::Wait(text.clone()));
                self.info = Some((text, Instant::now()));
            }
            Said::Error(text) => {
                if std::mem::take(&mut self.went_on) {
                    self.errors.clear();
                }
                self.errors.push(text);
            }
            Said::Done(true) => self.end(true),
            Said::Done(false) if self.answered => {
                self.checked();
                if self.errors.is_empty() {
                    let wrong = if self.answered_hidden {
                        "Wrong password. Try again."
                    } else {
                        "That didn't work. Try again."
                    };
                    self.errors.push(wrong.into());
                }
                self.start();
            }
            Said::Done(false) => {
                if self.errors.is_empty() {
                    self.errors.push("Couldn't authenticate.".into());
                }
                self.attempt = None;
                self.info = None;
                self.ask = Some(Ask::Retry);
            }
        }
    }

    /// The answer was looked at, if there was one.
    fn checked(&mut self) {
        if std::mem::take(&mut self.checking) {
            self.turn += 1;
        }
    }

    fn answer(&mut self, text: String) {
        let (Some(Ask::Type { hidden, .. }), Some(attempt)) = (&self.ask, &self.attempt) else {
            return;
        };
        if self.checking {
            return;
        }
        attempt.answer(text);
        self.answered = true;
        self.answered_hidden = *hidden;
        self.checking = true;
        self.errors.clear();
        self.info = None;
    }

    /// Someone else is to authenticate, by their login.
    fn pick(&mut self, user: &str) {
        let Some(request) = self.requests.front_mut() else {
            return;
        };
        if request.user != user && request.users.iter().any(|one| one["id"] == user) {
            request.user = user.to_owned();
            self.start_over();
        }
    }

    fn retry(&mut self) {
        if self.ask == Some(Ask::Retry) {
            self.start_over();
        }
    }

    /// Does the shell's `command`, if it's about this, and says whether it was.
    fn command(&mut self, command: &Value) -> bool {
        match command["cmd"].as_str() {
            Some("authentication-user") => self.pick(command["id"].as_str().unwrap_or_default()),
            Some("authentication-retry") => self.retry(),
            Some("authentication-cancel") => self.end(false),
            _ => return false,
        }
        true
    }

    /// What the shell shows.
    fn state(&self) -> Value {
        let request = self.requests.front().map(|request| {
            let ask = self.ask.as_ref().map(|ask| match ask {
                Ask::Type { label, hidden } => json!({ "label": label, "hidden": hidden }),
                Ask::Wait(text) => json!({ "wait": text }),
                Ask::Retry => json!({ "retry": true }),
            });
            // What there's to do is in the ask itself.
            let typing = matches!(self.ask, Some(Ask::Type { .. }));
            let note = self.info.as_ref().filter(|_| typing).map(|(text, _)| text);
            let error = (!self.errors.is_empty()).then(|| self.errors.join("\n"));
            json!({
                "id": request.id,
                "message": request.message,
                "action": request.action,
                "users": request.users,
                "user": request.user,
                "ask": ask,
                "note": note,
                "error": error,
                "checking": self.checking,
                "turn": self.turn,
            })
        });
        json!({ "type": "authentication", "request": request })
    }
}

impl Niri {
    /// Does what the data program says about authenticating, and says whether it was about that.
    pub fn authentication_data(&mut self, data: &Value) -> bool {
        match data["type"].as_str() {
            Some("authentication-asked") => {
                self.hear_authentication();
                self.authentication.request(data);
            }
            Some("authentication-gone") => {
                let id = data["id"].as_u64();
                id.into_iter().for_each(|id| self.authentication.gone(id));
            }
            _ => return false,
        }
        self.tell_authentication();
        true
    }

    /// Does what the shell asked about authenticating, of its `commands` to the data program,
    /// and gives back the rest.
    pub fn authentication_commands(&mut self, mut commands: Vec<Value>) -> Vec<Value> {
        let Some(scene) = &self.scene else {
            return commands;
        };
        let prompts = scene.has_prompt();
        for answer in scene.take_answers() {
            self.authentication.answer(answer);
        }
        commands.retain(|command| !self.authentication.command(command));
        if prompts != self.authentication.prompts && self.serves_shell() {
            // Without a prompt nothing would answer, so another program had better ask.
            self.authentication.prompts = prompts;
            self.data_command(&json!({ "cmd": "authentication-agent", "on": prompts }));
        }
        self.tell_authentication();
        commands
    }

    /// The data program ended, or was started over: it knows of no request, nor of the prompt.
    pub fn reset_authentication(&mut self) {
        self.authentication.clear();
        self.authentication.prompts = false;
        self.tell_authentication();
    }

    /// Hears what attempts say from here on.
    fn hear_authentication(&mut self) {
        if self.authentication.sender.is_some() {
            return;
        }
        let (sender, receiver) = channel::channel();
        let source = self.event_loop.insert_source(receiver, |event, _, state| {
            if let channel::Event::Msg((id, said)) = event {
                state.niri.authentication.heard(id, said);
                state.niri.tell_authentication();
            }
        });
        match source {
            Ok(_) => self.authentication.sender = Some(sender),
            Err(err) => warn!("error listening for who authenticates: {err:?}"),
        }
    }

    /// Tells the data program what ended, and the shell what to show if that changed.
    fn tell_authentication(&mut self) {
        for (id, ok) in std::mem::take(&mut self.authentication.ended) {
            self.data_command(&json!({ "cmd": "authentication-done", "id": id, "ok": ok }));
        }
        let state = self.authentication.state();
        let told = self.authentication.told.as_ref();
        // It starts with nothing to show.
        if told == Some(&state) || (told.is_none() && state["request"].is_null()) {
            return;
        }
        if let Some(scene) = &mut self.scene {
            scene.data_line(&state.to_string());
            self.authentication.told = Some(state);
            self.queue_redraw_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::os::unix::net::UnixListener;
    use std::path::Path;

    use super::*;

    /// What to authenticate with a stand-in for polkit's helper at `helper`.
    fn asking(helper: Helper) -> (Authentication, channel::Channel<(u64, Said)>) {
        let (sender, receiver) = channel::channel();
        let authentication = Authentication {
            helper,
            sender: Some(sender),
            ..Default::default()
        };
        (authentication, receiver)
    }

    /// No helper, for what's heard to be up to the test.
    fn nowhere() -> Helper {
        Helper {
            socket: PathBuf::from("/nonexistent/socket"),
            programs: Vec::new(),
        }
    }

    fn request(id: u64) -> Value {
        json!({
            "id": id, "cookie": format!("cookie-{id}"), "message": "Set the time.",
            "action": "org.example.set-time", "user": "ada",
            "users": [
                { "id": "ada", "name": "Ada Lovelace", "picture": null },
                { "id": "sam", "name": "Sam Rivera", "picture": null },
            ],
        })
    }

    fn password() -> Said {
        Said::Asks {
            label: String::from("Password"),
            hidden: true,
        }
    }

    impl Authentication {
        /// The attempt that runs now hears `said`.
        fn hears(&mut self, said: Said) {
            self.heard(self.attempts, said);
        }

        fn shown(&self) -> Value {
            self.state()["request"].clone()
        }
    }

    /// A folder of the test's own, which goes with it.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("bento-{name}-{}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn what_the_helper_says_is_read_with_its_escapes() {
        let said = |line: &str| parse(line.as_bytes()).unwrap();
        assert_eq!(said("PAM_PROMPT_ECHO_OFF Password: \n"), password());
        let code = Said::Asks {
            label: String::from("Code pour «ada»"),
            hidden: false,
        };
        assert_eq!(
            said("PAM_PROMPT_ECHO_ON Code pour \\302\\253ada\\302\\273:\n"),
            code
        );
        assert_eq!(
            said("PAM_TEXT_INFO Say \\\"hi\\\"\\nthen wait\n"),
            Said::Info(String::from("Say \"hi\"\nthen wait"))
        );
        assert_eq!(said("PAM_ERROR_MSG No\n"), Said::Error(String::from("No")));
        assert_eq!(said("SUCCESS\n"), Said::Done(true));
        assert_eq!(said("FAILURE\n"), Said::Done(false));
        assert_eq!(parse(b"HELLO\n"), None);
    }

    /// Goes on with what's heard until `until`.
    fn hear(
        authentication: &mut Authentication,
        receiver: &channel::Channel<(u64, Said)>,
        until: impl Fn(&Authentication) -> bool,
    ) {
        let started = Instant::now();
        while !until(authentication) {
            assert!(started.elapsed() < Duration::from_secs(20), "it hangs");
            match receiver.try_recv() {
                Ok((id, said)) => authentication.heard(id, said),
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }

    #[test]
    fn a_wrong_password_is_asked_again_and_a_right_one_ends_it_over_the_socket() {
        let dir = Folder::new("helper-socket");
        let socket = dir.0.join("socket");
        let listener = UnixListener::bind(&socket).unwrap();
        // Two attempts, as polkit's helper has them, and what each was sent.
        let helper = std::thread::spawn(move || {
            ["FAILURE", "SUCCESS"].map(|end| {
                let (stream, _) = listener.accept().unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let mut stream = stream;
                let mut read = || lines.next().unwrap().unwrap();
                let (user, cookie) = (read(), read());
                stream
                    .write_all(b"PAM_PROMPT_ECHO_OFF Password: \n")
                    .unwrap();
                let typed = read();
                stream.write_all(format!("{end}\n").as_bytes()).unwrap();
                [user, cookie, typed]
            })
        });

        let (mut asking, receiver) = asking(Helper {
            socket,
            programs: Vec::new(),
        });
        asking.request(&request(4));
        assert_eq!(asking.shown()["ask"], Value::Null);
        // Not asked yet, so it's no answer.
        asking.answer(String::from("early"));
        let asks = |asking: &Authentication| matches!(asking.ask, Some(Ask::Type { .. }));
        hear(&mut asking, &receiver, asks);
        let shown = asking.shown();
        assert_eq!(shown["ask"], json!({ "label": "Password", "hidden": true }));
        assert_eq!(shown["message"], "Set the time.");
        assert!(!asking.state().to_string().contains("cookie"));

        asking.answer(String::from("wröng"));
        assert_eq!(asking.shown()["checking"], true);
        hear(&mut asking, &receiver, |asking| {
            asking.attempts == 2 && asks(asking)
        });
        let again = asking.shown();
        assert_eq!(again["error"], "Wrong password. Try again.");
        assert_eq!(again["checking"], false);
        assert_ne!(again["turn"], shown["turn"]);

        asking.answer(String::from("right"));
        assert_eq!(asking.shown()["error"], Value::Null);
        hear(&mut asking, &receiver, |asking| asking.requests.is_empty());
        assert_eq!(asking.ended, [(4, true)]);
        assert_eq!(asking.shown(), Value::Null);
        assert_eq!(
            helper.join().unwrap(),
            [["ada", "cookie-4", "wröng"], ["ada", "cookie-4", "right"],]
        );
    }

    #[test]
    fn without_the_socket_the_helper_is_run_and_ended_with_the_request() {
        let dir = Folder::new("helper-program");
        let program = dir.0.join("helper");
        let pid = dir.0.join("pid");
        let script = format!(
            "#!/bin/sh\nread -r cookie\necho $$ > {}\n\
             echo \"PAM_TEXT_INFO $# $1 $cookie\"\necho 'PAM_PROMPT_ECHO_OFF Password:'\n\
             read -r typed\necho \"PAM_TEXT_INFO got $typed\"\nexec sleep 1000\n",
            pid.display()
        );
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();

        let (mut asking, receiver) = asking(Helper {
            programs: vec![dir.0.join("missing"), program],
            ..nowhere()
        });
        asking.request(&request(1));
        let asks = |asking: &Authentication| matches!(asking.ask, Some(Ask::Type { .. }));
        hear(&mut asking, &receiver, asks);
        // The cookie isn't among its arguments, which any program can read.
        assert_eq!(asking.shown()["note"], "1 ada cookie-1");
        asking.answer(String::from("it"));
        let waits = |asking: &Authentication| matches!(asking.ask, Some(Ask::Wait(_)));
        hear(&mut asking, &receiver, waits);
        assert_eq!(asking.shown()["ask"], json!({ "wait": "got it" }));

        let pid = std::fs::read_to_string(pid).unwrap();
        let process = PathBuf::from(format!("/proc/{}", pid.trim()));
        assert!(!Path::new("/proc/self").exists() || process.exists());
        asking.end(false);
        assert_eq!(asking.ended, [(1, false)]);
        let started = Instant::now();
        while process.exists() {
            assert!(started.elapsed() < Duration::from_secs(20), "it goes on");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn without_a_helper_it_says_so_rather_than_trying_over_and_over() {
        let (mut asking, receiver) = asking(nowhere());
        asking.request(&request(1));
        hear(&mut asking, &receiver, |asking| asking.ask.is_some());
        let shown = asking.shown();
        assert_eq!(shown["ask"], json!({ "retry": true }));
        assert_eq!(shown["error"], "Couldn't authenticate.");
        assert_eq!(asking.attempts, 1);
        assert!(asking.command(&json!({ "cmd": "authentication-retry" })));
        assert_eq!(asking.attempts, 2);
        assert_eq!(asking.shown()["error"], Value::Null);
    }

    #[test]
    fn requests_wait_their_turn_and_go_as_polkit_calls_them_off() {
        let (mut asking, _receiver) = asking(nowhere());
        for id in 1..=4 {
            asking.request(&request(id));
        }
        assert_eq!(asking.shown()["id"], 1);
        asking.hears(password());
        // One that waits goes unseen, with the one that's shown as it was.
        let shown = asking.shown();
        asking.gone(2);
        assert_eq!(asking.shown(), shown);
        asking.gone(1);
        assert_eq!(asking.shown()["id"], 3);
        assert_eq!(asking.shown()["ask"], Value::Null);
        // Those polkit called off have no answer to give it.
        assert!(asking.ended.is_empty());
        assert!(asking.command(&json!({ "cmd": "authentication-cancel" })));
        assert_eq!(asking.ended, [(3, false)]);
        assert_eq!(asking.shown()["id"], 4);
        asking.clear();
        assert_eq!(asking.shown(), Value::Null);
        assert!(asking.attempt.is_none());
    }

    #[test]
    fn someone_else_starts_over_and_the_last_ones_login_is_heard_no_more() {
        let (mut asking, _receiver) = asking(nowhere());
        asking.request(&request(1));
        asking.hears(password());
        let (before, turn) = (asking.attempts, asking.turn);
        let pick = |id: &str| json!({ "cmd": "authentication-user", "id": id });
        // Nobody who can, or who's asked already.
        for id in ["eve", "ada"] {
            assert!(asking.command(&pick(id)));
            assert_eq!(asking.attempts, before);
        }
        assert!(asking.command(&pick("sam")));
        assert_eq!(asking.shown()["user"], "sam");
        assert_eq!(asking.shown()["ask"], Value::Null);
        assert_ne!(asking.turn, turn);
        asking.heard(before, Said::Done(true));
        assert!(asking.ended.is_empty());
        assert!(!asking.command(&json!({ "cmd": "volume" })));
    }

    #[test]
    fn what_the_login_says_shows_while_its_about_whats_asked() {
        let (mut asking, _receiver) = asking(nowhere());
        asking.request(&request(1));
        // Right before it asks, it's about that.
        let locked = "The account is locked due to 3 failed logins.";
        asking.hears(Said::Info(String::from(locked)));
        assert_eq!(asking.shown()["ask"], json!({ "wait": locked }));
        assert_eq!(asking.shown()["note"], Value::Null);
        asking.hears(password());
        assert_eq!(asking.shown()["note"], locked);

        // A while before, it was something to do, which is over.
        asking.hears(Said::Info(String::from("Place your finger on the reader")));
        asking.info.as_mut().unwrap().1 -= 2 * REMARK;
        for _ in 0..2 {
            asking.hears(Said::Error(String::from("Failed to match")));
            asking.hears(Said::Info(String::from("Place it again")));
            asking.info.as_mut().unwrap().1 -= 2 * REMARK;
        }
        assert_eq!(asking.shown()["error"], "Failed to match");
        asking.hears(password());
        assert_eq!(asking.shown()["note"], Value::Null);

        // Its own words for what went wrong go before bento's.
        asking.answer(String::from("x"));
        asking.hears(Said::Error(String::from("The account is locked")));
        asking.hears(Said::Error(String::from("(10 minutes left to unlock)")));
        asking.hears(Said::Done(false));
        let error = "The account is locked\n(10 minutes left to unlock)";
        assert_eq!(asking.shown()["error"], error);
        asking.hears(password());
        assert_eq!(asking.shown()["error"], error);
    }
}
