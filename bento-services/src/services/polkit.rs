//! polkit's authentication agent for the session: when an app needs admin rights, polkit asks it
//! for someone who has them to authenticate.
//!
//! It only passes on what polkit asks, and tells polkit once that's done. bento shows the prompt
//! and talks to polkit's helper itself, so that a password never comes here.
//!
//! polkit has one agent for each session. Where another program is it, this one steps aside, and
//! takes over once it's gone.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ffi::{CStr, CString};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;
use gio::{
    BusType, DBusConnection, DBusMethodInvocation, DBusNodeInfo, DBusSignalFlags, RegistrationId,
    SignalSubscription,
};
use glib::{Variant, VariantDict};
use serde_json::{json, Value};

use super::dbus;

const POLKIT: &str = "org.freedesktop.PolicyKit1";
const AUTHORITY_PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
const AUTHORITY: &str = "org.freedesktop.PolicyKit1.Authority";
const PATH: &str = "/org/bento/PolicyKit1/AuthenticationAgent";
const INTERFACE: &str = "org.freedesktop.PolicyKit1.AuthenticationAgent";
const CANCELLED: &str = "org.freedesktop.PolicyKit1.Error.Cancelled";
const FAILED: &str = "org.freedesktop.PolicyKit1.Error.Failed";

const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_PATH: &str = "/org/freedesktop/login1";
const LOGIND_MANAGER: &str = "org.freedesktop.login1.Manager";
const LOGIND_SESSION: &str = "org.freedesktop.login1.Session";
const LOGIND_USER: &str = "org.freedesktop.login1.User";

const XML: &str = r#"
<node>
  <interface name="org.freedesktop.PolicyKit1.AuthenticationAgent">
    <method name="BeginAuthentication">
      <arg type="s" name="action_id" direction="in"/>
      <arg type="s" name="message" direction="in"/>
      <arg type="s" name="icon_name" direction="in"/>
      <arg type="a{ss}" name="details" direction="in"/>
      <arg type="s" name="cookie" direction="in"/>
      <arg type="a(sa{sv})" name="identities" direction="in"/>
    </method>
    <method name="CancelAuthentication">
      <arg type="s" name="cookie" direction="in"/>
    </method>
  </interface>
</node>
"#;

/// How long after bento is there it becomes the agent. An agent the user starts with the session
/// is there by then, and stays the one that asks.
const WAIT: Duration = Duration::from_secs(5);

type Say = fn(&Value);

/// What polkit waits for, by the number bento knows it by.
struct Waiting {
    cookie: String,
    invocation: DBusMethodInvocation,
}

pub struct Agent {
    bus_type: BusType,
    say: Say,
    /// Whether bento has a prompt to show.
    on: Cell<bool>,
    watch: RefCell<Option<dbus::NameWatch>>,
    /// polkit's connection, and its own name on it, while it's there.
    polkit: RefCell<Option<(DBusConnection, String)>>,
    object: RefCell<Option<RegistrationId>>,
    changes: RefCell<Option<SignalSubscription>>,
    /// The session it's the agent of, once it is.
    session: RefCell<Option<String>>,
    registering: Cell<bool>,
    /// Why polkit didn't take it last, to log each reason once.
    refused: RefCell<Option<String>>,
    soon: dbus::Soon,
    waiting: RefCell<BTreeMap<u64, Waiting>>,
    last: Cell<u64>,
}

impl Agent {
    /// An agent that isn't polkit's yet. `say` hears `{ "type": "authentication-asked" }` with
    /// what polkit asks, and `{ "type": "authentication-gone", id }` when it no longer does.
    pub fn new(bus_type: BusType, say: Say) -> Rc<Self> {
        Rc::new(Self {
            bus_type,
            say,
            on: Cell::default(),
            watch: RefCell::default(),
            polkit: RefCell::default(),
            object: RefCell::default(),
            changes: RefCell::default(),
            session: RefCell::default(),
            registering: Cell::default(),
            refused: RefCell::default(),
            soon: dbus::Soon::default(),
            waiting: RefCell::default(),
            last: Cell::default(),
        })
    }

    /// Whether bento has a prompt, for this to be polkit's agent or to stop being it.
    pub fn serve(self: &Rc<Self>, on: bool) {
        if self.on.replace(on) == on {
            return;
        }
        if on {
            let weak = Rc::downgrade(self);
            glib::timeout_add_local_once(WAIT, move || {
                if let Some(this) = weak.upgrade() {
                    this.start();
                }
            });
        } else {
            self.stop();
        }
    }

    fn start(self: &Rc<Self>) {
        if !self.on.get() || self.watch.borrow().is_some() {
            return;
        }
        let (appeared, vanished) = (Rc::downgrade(self), Rc::downgrade(self));
        // polkit starts as it's first asked for something, and one that starts again knows of no
        // agent.
        let watch = dbus::watch_started_name(
            self.bus_type,
            POLKIT,
            move |bus, owner| {
                if let Some(this) = appeared.upgrade() {
                    this.appeared(bus, owner);
                }
            },
            move || {
                if let Some(this) = vanished.upgrade() {
                    this.vanished();
                }
            },
        );
        *self.watch.borrow_mut() = Some(watch);
    }

    fn appeared(self: &Rc<Self>, bus: DBusConnection, owner: &str) {
        self.vanished();
        *self.polkit.borrow_mut() = Some((bus.clone(), owner.to_owned()));
        self.export(&bus);
        // polkit says so when an agent goes, among other changes.
        let weak = Rc::downgrade(self);
        let changes = bus.subscribe_to_signal(
            Some(POLKIT),
            Some(AUTHORITY),
            Some("Changed"),
            Some(AUTHORITY_PATH),
            None,
            DBusSignalFlags::NONE,
            move |_| {
                let Some(this) = weak.upgrade() else { return };
                if this.session.borrow().is_some() {
                    return;
                }
                let weak = Rc::downgrade(&this);
                this.soon.ask(Duration::from_secs(1), move || {
                    if let Some(this) = weak.upgrade() {
                        this.register();
                    }
                });
            },
        );
        *self.changes.borrow_mut() = Some(changes);
        self.register();
    }

    /// polkit is gone, and what it asked with it.
    fn vanished(&self) {
        self.give_up();
        self.session.take();
        self.changes.take();
        if let Some((bus, _)) = self.polkit.take() {
            if let Some(object) = self.object.take() {
                let _ = bus.unregister_object(object);
            }
        }
    }

    fn stop(&self) {
        self.watch.take();
        let polkit = self.polkit.borrow().clone();
        if let (Some((bus, _)), Some(session)) = (polkit, self.session.take()) {
            glib::spawn_future_local(async move {
                let args = dbus::args([subject(&session), PATH.to_variant()]);
                let method = "UnregisterAuthenticationAgent";
                let _ =
                    dbus::call(&bus, POLKIT, AUTHORITY_PATH, AUTHORITY, method, Some(args)).await;
            });
        }
        self.vanished();
    }

    /// Ends everything polkit waits for.
    fn give_up(&self) {
        for (id, waiting) in self.waiting.take() {
            waiting
                .invocation
                .return_dbus_error(CANCELLED, "Nothing asks for it anymore");
            (self.say)(&json!({ "type": "authentication-gone", "id": id }));
        }
    }

    fn export(self: &Rc<Self>, bus: &DBusConnection) {
        let info = DBusNodeInfo::for_xml(XML)
            .ok()
            .and_then(|node| node.lookup_interface(INTERFACE));
        let Some(info) = info else {
            eprintln!("bento-services: the authentication agent's interface doesn't parse");
            return;
        };
        let weak = Rc::downgrade(self);
        let object = bus
            .register_object(PATH, &info)
            .method_call(move |_, sender, _, _, method, parameters, invocation| {
                match weak.upgrade() {
                    Some(this) => this.call(sender, method, &parameters, invocation),
                    None => invocation.return_dbus_error(FAILED, "The agent stopped"),
                }
            })
            .build();
        match object {
            Ok(object) => *self.object.borrow_mut() = Some(object),
            Err(err) => eprintln!("bento-services: can't serve polkit: {err}"),
        }
    }

    /// Asks polkit to make this the session's agent.
    fn register(self: &Rc<Self>) {
        let Some((bus, owner)) = self.polkit.borrow().clone() else {
            return;
        };
        if self.session.borrow().is_some() || self.registering.replace(true) {
            return;
        }
        let this = self.clone();
        glib::spawn_future_local(async move {
            let done = register(&bus).await;
            this.registering.set(false);
            let same = this
                .polkit
                .borrow()
                .as_ref()
                .is_some_and(|(_, now)| *now == owner);
            if !same {
                // polkit started again meanwhile, or this stopped, which left the agent's bus
                // name there.
                if this.polkit.borrow().is_some() {
                    this.register();
                } else if let Ok(session) = done {
                    let args = dbus::args([subject(&session), PATH.to_variant()]);
                    let method = "UnregisterAuthenticationAgent";
                    let _ = dbus::call(&bus, POLKIT, AUTHORITY_PATH, AUTHORITY, method, Some(args))
                        .await;
                }
                return;
            }
            match done {
                Ok(session) => {
                    *this.session.borrow_mut() = Some(session);
                    this.refused.take();
                }
                Err(err) => {
                    // Another program asking is how it's meant to be then, and polkit says so.
                    if this.refused.borrow().as_ref() != Some(&err) {
                        eprintln!("bento-services: bento doesn't ask for passwords: {err}");
                    }
                    *this.refused.borrow_mut() = Some(err);
                }
            }
        });
    }

    fn call(
        &self,
        sender: Option<&str>,
        method: &str,
        parameters: &Variant,
        invocation: DBusMethodInvocation,
    ) {
        // Anyone else could only be after getting the user to type a password.
        let from_polkit = self
            .polkit
            .borrow()
            .as_ref()
            .is_some_and(|(_, owner)| sender == Some(owner));
        if !from_polkit {
            invocation.return_dbus_error(
                "org.freedesktop.DBus.Error.AccessDenied",
                "Only polkit asks this",
            );
            return;
        }
        match method {
            "BeginAuthentication" => {
                let id = self.last.get() + 1;
                self.last.set(id);
                match asked(id, parameters, Path::new("/proc")) {
                    Ok(mut asked) => {
                        asked["type"] = json!("authentication-asked");
                        let cookie = asked["cookie"].as_str().unwrap_or_default().to_owned();
                        let waiting = Waiting { cookie, invocation };
                        self.waiting.borrow_mut().insert(id, waiting);
                        (self.say)(&asked);
                    }
                    Err(err) => invocation.return_dbus_error(FAILED, err),
                }
            }
            "CancelAuthentication" => {
                let cookie = parameters.child_value(0);
                let id = self
                    .waiting
                    .borrow()
                    .iter()
                    .find(|(_, waiting)| Some(waiting.cookie.as_str()) == cookie.str())
                    .map(|(id, _)| *id);
                if let Some(id) = id {
                    self.done(id, false);
                    (self.say)(&json!({ "type": "authentication-gone", "id": id }));
                }
                invocation.return_value(None);
            }
            _ => invocation.return_dbus_error(
                "org.freedesktop.DBus.Error.UnknownMethod",
                &format!("No method {method}"),
            ),
        }
    }

    /// Request `id` ended, authenticated or refused. polkit's helper told polkit who
    /// authenticated already.
    pub fn done(&self, id: u64, ok: bool) {
        let Some(waiting) = self.waiting.borrow_mut().remove(&id) else {
            return;
        };
        if ok {
            waiting.invocation.return_value(None);
        } else {
            waiting
                .invocation
                .return_dbus_error(CANCELLED, "The request was refused");
        }
    }
}

/// Registers the agent for the session this is in, and gives the session, or why it didn't.
async fn register(bus: &DBusConnection) -> Result<String, String> {
    let session = session(bus)
        .await
        .ok_or_else(|| String::from("logind knows of no session"))?;
    // What polkit words its messages in.
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|locale| !locale.is_empty())
        .unwrap_or_else(|| String::from("C"));
    let args = dbus::args([subject(&session), locale.to_variant(), PATH.to_variant()]);
    let reply = bus.call_future(
        Some(POLKIT),
        AUTHORITY_PATH,
        AUTHORITY,
        "RegisterAuthenticationAgent",
        Some(&args),
        None,
        gio::DBusCallFlags::NONE,
        -1,
    );
    match reply.await {
        Ok(_) => Ok(session),
        Err(mut err) => {
            gio::DBusError::strip_remote_error(&mut err);
            Err(err.message().to_owned())
        }
    }
}

/// The session `id` as polkit takes it.
fn subject(id: &str) -> Variant {
    let details = VariantDict::new(None);
    details.insert("session-id", id);
    dbus::args(["unix-session".to_variant(), details.end()])
}

/// The session this is in, as polkit works it out itself, since it only takes an agent that says
/// the same: the one the process belongs to, or for one that's in none, as a systemd user service
/// is, the user's graphical one.
async fn session(bus: &DBusConnection) -> Option<String> {
    let ask = |method: &'static str, id: u32| async move {
        let reply = bus.call_future(
            Some(LOGIND),
            LOGIND_PATH,
            LOGIND_MANAGER,
            method,
            Some(&(id,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
        );
        Some(reply.await.ok()?.child_value(0).str()?.to_owned())
    };
    if let Some(path) = ask("GetSessionByPID", std::process::id()).await {
        let id = dbus::property(bus, LOGIND, &path, LOGIND_SESSION, "Id").await;
        return id.ok()?.str().map(String::from);
    }
    // SAFETY: it can't fail and touches nothing.
    let path = ask("GetUser", unsafe { libc::getuid() }).await?;
    let display = dbus::property(bus, LOGIND, &path, LOGIND_USER, "Display").await;
    let id = display.ok()?.try_child_value(0)?.str()?.to_owned();
    (!id.is_empty()).then_some(id)
}

/// What polkit asks with `BeginAuthentication`'s `parameters`, as bento gets it, or why it can't
/// be asked. `proc` is where the system's processes are, `/proc`.
fn asked(id: u64, parameters: &Variant, proc: &Path) -> Result<Value, &'static str> {
    let text = |at: usize| {
        parameters
            .child_value(at)
            .str()
            .unwrap_or_default()
            .to_owned()
    };
    let details = VariantDict::new(None);
    for entry in parameters.child_value(3).iter() {
        if let Some(key) = entry.child_value(0).str() {
            details.insert_value(key, &entry.child_value(1));
        }
    }
    // What `pkexec` runs says more than that it's `pkexec` running something. polkit keeps it to
    // itself, but for which process it is.
    let caller: Option<String> = dbus::lookup(&details, "polkit.caller-pid");
    let command =
        caller.and_then(|pid| pkexec_command(&proc.join(pid.parse::<u32>().ok()?.to_string())));
    // polkit has put the members of the groups that can in it already.
    let uids = parameters.child_value(5).iter().filter_map(|identity| {
        let details = VariantDict::new(Some(&identity.child_value(1)));
        (identity.child_value(0).str() == Some("unix-user"))
            .then(|| dbus::lookup::<u32>(&details, "uid"))?
    });
    let users: Vec<User> = uids.filter_map(user).collect();
    // SAFETY: it can't fail and touches nothing.
    let me = unsafe { libc::getuid() };
    // The user themself, if they can, or else whoever polkit has first.
    let first = users
        .iter()
        .find(|user| user.uid == me)
        .or_else(|| users.first())
        .ok_or("There's no user to authenticate as")?;
    Ok(json!({
        "id": id,
        "cookie": text(4),
        "message": text(1),
        "action": command.unwrap_or_else(|| text(0)),
        "user": first.login,
        "users": users.iter().map(|user| json!({
            "id": user.login, "name": user.name, "picture": user.picture,
        })).collect::<Vec<_>>(),
    }))
}

/// The command that the process in `process`, its folder in `/proc`, is to run, if it's `pkexec`
/// and is given one.
fn pkexec_command(process: &Path) -> Option<String> {
    let status = std::fs::read_to_string(process.join("status")).ok()?;
    let field = |name: &str| {
        let line = status.lines().find_map(|line| line.strip_prefix(name));
        line.map(|line| line.split_whitespace().collect::<Vec<_>>())
    };
    // Its effective user is the second. Anyone can name a program `pkexec`, but only the real one
    // runs as root.
    if field("Name:")? != ["pkexec"] || field("Uid:")?.get(1) != Some(&"0") {
        return None;
    }
    let line = std::fs::read(process.join("cmdline")).ok()?;
    let line = line.strip_suffix(b"\0").unwrap_or(&line);
    let mut args = line
        .split(|byte| *byte == 0)
        .map(String::from_utf8_lossy)
        .skip(1)
        .peekable();
    // Its own options come before the command.
    while let Some(option) = args.next_if(|arg| arg.starts_with('-')) {
        match &*option {
            "--user" | "-u" => drop(args.next()),
            "--disable-internal-agent" | "--keep-cwd" => (),
            // One it has since: better no command than a wrong one.
            _ => return None,
        }
    }
    let command: Vec<String> = args.map(|arg| shown(&arg)).collect();
    (!command.is_empty()).then(|| command.join(" "))
}

/// An argument as a shell takes it, quoted where it needs to be to tell where it ends. What would
/// break the line or turn its direction around, to pass for something else, is written out.
fn shown(arg: &str) -> String {
    let turns = |c: char| matches!(c, '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let mut text = String::new();
    for c in arg.chars() {
        if c.is_control() || turns(c) {
            text.extend(c.escape_default());
        } else {
            text.push(c);
        }
    }
    let plain = |c: char| c.is_alphanumeric() || "_@%+=:,./-".contains(c);
    if !text.is_empty() && text.chars().all(plain) {
        return text;
    }
    glib::shell_quote(&text).to_string_lossy().into_owned()
}

struct User {
    uid: u32,
    login: String,
    name: String,
    picture: Option<String>,
}

/// The user `uid`, as the system knows them.
fn user(uid: u32) -> Option<User> {
    let mut buffer = vec![0 as libc::c_char; 16 * 1024];
    let mut found = std::ptr::null_mut();
    // SAFETY: a zeroed passwd is only written to.
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    // SAFETY: the buffer is as long as it says, and outlives what `entry` points to in it.
    unsafe {
        libc::getpwuid_r(
            uid,
            &mut entry,
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut found,
        )
    };
    if found.is_null() {
        return None;
    }
    let text = |at: *const libc::c_char| {
        if at.is_null() {
            return String::new();
        }
        // SAFETY: getpwuid_r's strings end in a NUL, within the buffer.
        let text: CString = unsafe { CStr::from_ptr(at) }.to_owned();
        text.to_string_lossy().into_owned()
    };
    let (login, gecos, home) = (
        text(entry.pw_name),
        text(entry.pw_gecos),
        text(entry.pw_dir),
    );
    // Their name is the first of the fields that are in it.
    let real = gecos.split(',').next().unwrap_or_default().trim();
    let name = match (uid, real) {
        (0, _) => String::from("Administrator"),
        (_, "") => login.clone(),
        (_, real) => real.to_owned(),
    };
    let pictures = [
        Path::new("/var/lib/AccountsService/icons").join(&login),
        Path::new(&home).join(".face"),
    ];
    let picture = pictures
        .iter()
        .find(|picture| super::places::readable(picture))
        .map(|picture| picture.to_string_lossy().into_owned());
    Some(User {
        uid,
        login,
        name,
        picture,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::{BufRead as _, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::time::Instant;

    use super::*;

    fn identities(uids: &[u32]) -> Variant {
        let of = |uid: &u32| {
            let details = VariantDict::new(None);
            details.insert("uid", uid);
            dbus::args(["unix-user".to_variant(), details.end()])
        };
        let ty = glib::VariantTy::new("(sa{sv})").unwrap();
        Variant::array_from_iter_with_type(ty, uids.iter().map(of))
    }

    fn begin(cookie: &str, details: &[(&str, &str)], uids: &[u32]) -> Variant {
        let details: HashMap<&str, &str> = details.iter().copied().collect();
        dbus::args([
            "org.example.set-time".to_variant(),
            "Set the time.".to_variant(),
            "".to_variant(),
            details.to_variant(),
            cookie.to_variant(),
            identities(uids),
        ])
    }

    #[test]
    fn what_polkit_asks_has_the_command_and_the_users_who_can() {
        let me = unsafe { libc::getuid() };
        // Nobody has this one.
        let nobody = 4_111_111_111;
        let from = begin("a-cookie", &[], &[nobody, 0, me]);
        let asked_ = asked(7, &from, Path::new("/proc")).unwrap();
        assert_eq!(asked_["id"], 7);
        assert_eq!(asked_["cookie"], "a-cookie");
        assert_eq!(asked_["message"], "Set the time.");
        assert_eq!(asked_["action"], "org.example.set-time");
        let users = asked_["users"].as_array().unwrap();
        assert_eq!(users[0]["id"], "root");
        assert_eq!(users[0]["name"], "Administrator");
        assert_eq!(users.len(), 2);
        // The user themself first, whoever polkit names first.
        assert_eq!(asked_["user"], user(me).unwrap().login);

        let none = begin("c", &[], &[nobody]);
        assert!(asked(9, &none, Path::new("/proc")).is_err());
    }

    /// polkit says which process asks and nothing of what `pkexec` is to run.
    #[test]
    fn what_pkexec_runs_is_shown_whole_and_only_for_pkexec() {
        let proc = std::env::temp_dir().join(format!("bento-pkexec-{}", std::process::id()));
        let action = |name: &str, effective: u32, args: &[&str]| {
            let process = proc.join("4242");
            std::fs::create_dir_all(&process).unwrap();
            let status = format!("Name:\t{name}\nPid:\t4242\nUid:\t1000\t{effective}\t0\t0\n");
            std::fs::write(process.join("status"), status).unwrap();
            let args: String = args.iter().map(|arg| format!("{arg}\0")).collect();
            std::fs::write(process.join("cmdline"), args).unwrap();
            let pids = [
                ("polkit.caller-pid", "4242"),
                ("polkit.subject-pid", "4000"),
            ];
            let asked = asked(1, &begin("a", &pids, &[0]), &proc).unwrap();
            asked["action"].as_str().unwrap().to_owned()
        };
        let pkexec = |args: &[&str]| action("pkexec", 0, args);
        assert_eq!(
            pkexec(&["pkexec", "tee", "/etc/environment"]),
            "tee /etc/environment"
        );
        // Without its own options, but with the command's.
        assert_eq!(
            pkexec(&[
                "/usr/bin/pkexec",
                "--user",
                "sam",
                "--keep-cwd",
                "ls",
                "--user",
                "-l"
            ]),
            "ls --user -l"
        );
        // Where one argument ends shows, and none can break the line to look like bento's words.
        assert_eq!(
            pkexec(&["pkexec", "sh", "-c", "rm -r /srv", "", "a\nb\u{202e}"]),
            r"sh -c 'rm -r /srv' '' 'a\nb\u{202e}'"
        );

        let own = "org.example.set-time";
        // It says itself that it runs a shell.
        assert_eq!(pkexec(&["pkexec"]), own);
        // Anyone can call a program that, but not run it as root.
        assert_eq!(action("pkexec", 1000, &["pkexec", "true"]), own);
        assert_eq!(action("timedated", 0, &["timedated", "x"]), own);
        std::fs::remove_dir_all(&proc).unwrap();
        assert_eq!(
            asked(
                1,
                &begin("a", &[("polkit.caller-pid", "4242")], &[0]),
                &proc
            )
            .unwrap()["action"],
            own
        );
    }

    /// A message bus of the test's own, standing in for the system's.
    struct Bus(Child, std::path::PathBuf, String);

    impl Bus {
        fn start() -> Self {
            let dir = std::env::temp_dir().join(format!("bento-polkit-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let config = dir.join("bus.conf");
            let text = format!(
                r#"<busconfig><listen>unix:path={}/bus</listen><policy context="default">
                <allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/>
                <allow own="*"/>
                </policy></busconfig>"#,
                dir.display()
            );
            std::fs::write(&config, text).unwrap();
            let mut daemon = Command::new("dbus-daemon")
                .arg(format!("--config-file={}", config.display()))
                .args(["--nofork", "--print-address"])
                .stdout(Stdio::piped())
                .spawn()
                .expect("dbus-daemon, which this needs");
            let mut address = String::new();
            let mut output = BufReader::new(daemon.stdout.take().unwrap());
            output.read_line(&mut address).unwrap();
            Self(daemon, dir, address.trim().to_owned())
        }

        fn connect(&self) -> DBusConnection {
            DBusConnection::for_address_sync(
                &self.2,
                gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                    | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
                None,
                gio::Cancellable::NONE,
            )
            .unwrap()
        }
    }

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
            let _ = std::fs::remove_dir_all(&self.1);
        }
    }

    thread_local! {
        static SAID: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
    }

    const FAKE: &str = r#"
<node>
  <interface name="org.freedesktop.PolicyKit1.Authority">
    <method name="RegisterAuthenticationAgent">
      <arg type="(sa{sv})" direction="in"/><arg type="s" direction="in"/>
      <arg type="s" direction="in"/>
    </method>
    <method name="UnregisterAuthenticationAgent">
      <arg type="(sa{sv})" direction="in"/><arg type="s" direction="in"/>
    </method>
  </interface>
  <interface name="org.freedesktop.login1.Manager">
    <method name="GetSessionByPID">
      <arg type="u" direction="in"/><arg type="o" direction="out"/>
    </method>
    <method name="GetUser"><arg type="u" direction="in"/><arg type="o" direction="out"/></method>
  </interface>
  <interface name="org.freedesktop.login1.User">
    <property name="Display" type="(so)" access="read"/>
  </interface>
</node>"#;

    /// polkit and logind as far as the agent needs them: a user whose process is in no session,
    /// and who has a graphical one, `c7`.
    struct Fake {
        /// The agent there is, by its name on the bus and its session.
        agent: RefCell<Option<(String, String)>>,
        bus: DBusConnection,
        objects: RefCell<Vec<RegistrationId>>,
    }

    impl Fake {
        fn start(bus: DBusConnection) -> Rc<Self> {
            let this = Rc::new(Self {
                agent: RefCell::default(),
                bus,
                objects: RefCell::default(),
            });
            let node = DBusNodeInfo::for_xml(FAKE).unwrap();
            for (path, interface) in [
                (AUTHORITY_PATH, AUTHORITY),
                (LOGIND_PATH, LOGIND_MANAGER),
                ("/org/freedesktop/login1/user/me", LOGIND_USER),
            ] {
                let weak = Rc::downgrade(&this);
                let object = this
                    .bus
                    .register_object(path, &node.lookup_interface(interface).unwrap())
                    .method_call(move |_, sender, _, _, method, args, invocation| {
                        let this = weak.upgrade().unwrap();
                        this.call(sender.unwrap(), method, &args, invocation);
                    })
                    .property(|_, _, _, _, _| {
                        let path = dbus::object("/org/freedesktop/login1/session/c7").unwrap();
                        dbus::args(["c7".to_variant(), path])
                    })
                    .build();
                this.objects.borrow_mut().push(object.unwrap());
            }
            this.name("RequestName", LOGIND);
            this.name("RequestName", POLKIT);
            this
        }

        fn name(&self, method: &str, name: &str) {
            let args = match method {
                "RequestName" => (name, 0u32).to_variant(),
                _ => (name,).to_variant(),
            };
            let bus = "org.freedesktop.DBus";
            self.bus
                .call_sync(
                    Some(bus),
                    "/org/freedesktop/DBus",
                    bus,
                    method,
                    Some(&args),
                    None,
                    gio::DBusCallFlags::NONE,
                    -1,
                    gio::Cancellable::NONE,
                )
                .unwrap();
        }

        fn call(
            &self,
            sender: &str,
            method: &str,
            args: &Variant,
            invocation: DBusMethodInvocation,
        ) {
            let session = || {
                let details = VariantDict::new(Some(&args.child_value(0).child_value(1)));
                dbus::lookup::<String>(&details, "session-id").unwrap()
            };
            match method {
                "GetUser" => {
                    let path = dbus::object("/org/freedesktop/login1/user/me").unwrap();
                    invocation.return_value(Some(&dbus::args([path])));
                }
                "RegisterAuthenticationAgent" if self.agent.borrow().is_none() => {
                    *self.agent.borrow_mut() = Some((sender.to_owned(), session()));
                    invocation.return_value(None);
                    self.changed();
                }
                "UnregisterAuthenticationAgent" => {
                    self.agent.take();
                    invocation.return_value(None);
                    self.changed();
                }
                _ => invocation.return_dbus_error(FAILED, "No"),
            }
        }

        fn changed(&self) {
            self.bus
                .emit_signal(None, AUTHORITY_PATH, AUTHORITY, "Changed", None)
                .unwrap();
        }

        /// Asks the agent, from `bus`, and says how that ended once it does.
        fn ask(
            &self,
            bus: &DBusConnection,
            method: &str,
            args: &Variant,
        ) -> Rc<RefCell<Option<String>>> {
            let ended = Rc::new(RefCell::new(None));
            let done = ended.clone();
            let agent = self.agent.borrow().clone().unwrap().0;
            bus.call(
                Some(&agent),
                PATH,
                INTERFACE,
                method,
                Some(args),
                None,
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
                move |reply| {
                    let end = match reply {
                        Ok(_) => String::from("ok"),
                        Err(err) => gio::DBusError::remote_error(&err).unwrap().to_string(),
                    };
                    *done.borrow_mut() = Some(end);
                },
            );
            ended
        }
    }

    #[test]
    fn it_asks_for_polkit_unless_another_agent_does() {
        let bus = Bus::start();
        // Only this test uses the system's bus, which it's never to be here.
        std::env::set_var("DBUS_SYSTEM_BUS_ADDRESS", &bus.2);
        let _alone = crate::services::MAIN_CONTEXT
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // The program's own, where its timers run.
        let context = glib::MainContext::default();
        let run = || {
            let until = |what: &str, done: &dyn Fn() -> bool| {
                let started = Instant::now();
                while !done() {
                    assert!(started.elapsed() < Duration::from_secs(20), "{what}");
                    context.iteration(false);
                    std::thread::sleep(Duration::from_millis(1));
                }
            };
            let shared = gio::bus_get_sync(BusType::System, gio::Cancellable::NONE).unwrap();
            shared.set_exit_on_close(false);
            let me = shared.unique_name().unwrap().to_string();
            let said = || SAID.with(|said| said.take());

            // Another agent is there first: this one steps aside.
            let fake = Fake::start(bus.connect());
            let other = (String::from(":other"), String::from("c7"));
            *fake.agent.borrow_mut() = Some(other.clone());
            let agent = Agent::new(BusType::System, |value| {
                SAID.with(|said| said.borrow_mut().push(value.clone()));
            });
            agent.on.set(true);
            agent.start();
            until("it's refused", &|| agent.refused.borrow().is_some());
            assert_eq!(*fake.agent.borrow(), Some(other));

            // It goes, and this one takes over, for the graphical session.
            fake.agent.take();
            fake.changed();
            until("it takes over", &|| agent.session.borrow().is_some());
            assert_eq!(*fake.agent.borrow(), Some((me, String::from("c7"))));

            // polkit's request ends as bento says, authenticated or refused.
            for (cookie, ok, end) in [("a", true, "ok"), ("b", false, CANCELLED)] {
                let asked = fake.ask(&fake.bus, "BeginAuthentication", &begin(cookie, &[], &[0]));
                until("it's asked", &|| {
                    SAID.with(|said| !said.borrow().is_empty())
                });
                let heard = said();
                assert_eq!(heard[0]["type"], "authentication-asked");
                assert_eq!(heard[0]["cookie"], cookie);
                assert_eq!(*asked.borrow(), None);
                agent.done(heard[0]["id"].as_u64().unwrap(), ok);
                until("polkit hears", &|| asked.borrow().is_some());
                assert_eq!(asked.borrow().as_deref(), Some(end));
            }

            // polkit calls one off.
            let asked = fake.ask(&fake.bus, "BeginAuthentication", &begin("c", &[], &[0]));
            until("it's asked", &|| {
                SAID.with(|said| !said.borrow().is_empty())
            });
            let id = said()[0]["id"].clone();
            fake.ask(&fake.bus, "CancelAuthentication", &("c",).to_variant());
            until("it's called off", &|| asked.borrow().is_some());
            assert_eq!(said(), [json!({ "type": "authentication-gone", "id": id })]);

            // Anyone else who asks is refused, and bento hears nothing.
            let stranger = bus.connect();
            let asked = fake.ask(&stranger, "BeginAuthentication", &begin("d", &[], &[0]));
            until("a stranger is refused", &|| asked.borrow().is_some());
            let denied = "org.freedesktop.DBus.Error.AccessDenied";
            assert_eq!(asked.borrow().as_deref(), Some(denied));
            assert!(said().is_empty());

            // polkit starts again, and knows of no agent.
            fake.ask(&fake.bus, "BeginAuthentication", &begin("e", &[], &[0]));
            until("it's asked", &|| {
                SAID.with(|said| !said.borrow().is_empty())
            });
            said();
            fake.name("ReleaseName", POLKIT);
            until("it's gone", &|| agent.session.borrow().is_none());
            assert_eq!(said()[0]["type"], "authentication-gone");
            fake.agent.take();
            fake.name("RequestName", POLKIT);
            until("it registers again", &|| agent.session.borrow().is_some());

            // Without a prompt it isn't the agent, for another to be.
            agent.serve(false);
            until("it unregisters", &|| fake.agent.borrow().is_none());

            // The answer to that is still on its way, and comes before that to a later question.
            let answered = Rc::new(Cell::new(false));
            let done = answered.clone();
            glib::spawn_future_local(async move {
                let user = Some((0u32,).to_variant());
                let _ = dbus::call(
                    &shared,
                    LOGIND,
                    LOGIND_PATH,
                    LOGIND_MANAGER,
                    "GetUser",
                    user,
                )
                .await;
                done.set(true);
            });
            until("its last answer comes", &|| answered.get());
            // What they listened with is let go of on the loop.
            drop((agent, fake));
            while context.iteration(false) {}
        };
        context.with_thread_default(run).unwrap();
        // What's left would run on the thread of the test that has the loop next, and end them all.
        std::thread::sleep(Duration::from_millis(100));
        assert!(!context.pending(), "it leaves nothing on the loop");
    }
}
