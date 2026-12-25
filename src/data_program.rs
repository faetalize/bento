//! The data program, `bento-services`: it reads the sound devices, the displays' brightness,
//! what's playing and the rest, and does what bento's shell and bento's own actions ask of it, a
//! JSON object a line each way.
//!
//! bento keeps it running whatever shell runs. With bento's own shell it does all the shell shows.
//! Without it, it's started with `--no-shell` and does only what bento itself needs, the
//! brightness, the keyboard's backlight, the sound and what plays for its actions, and what's using
//! the screen, the microphones and the cameras for its IPC, so it takes nothing from another
//! shell, like the notifications or the tray.

use std::io::{Read as _, Write as _};
use std::process::{Child, ChildStdin};
use std::time::{Duration, Instant};

use bento_ipc::{CastTarget, DeviceUse, Event};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{Interest, Mode, PostAction, RegistrationToken};

use crate::niri::{Niri, State};

unsafe extern "C" {
    fn tzset();
}

/// How long after the data program went it's started again.

const RETRY: Duration = Duration::from_secs(5);

/// How many lines are kept for bento's own shell before it's there, the oldest going first.
const KEPT: usize = 4096;

/// The data program while it runs, and the timer that starts it again after it went.
#[derive(Default)]
pub struct DataProgram {
    running: Option<Running>,
    retry: Option<RegistrationToken>,
    /// What it said for bento's own shell before the shell was there: the program starts with
    /// the config, and the shell with the first frame after.
    early: Vec<String>,
    uses: DeviceUses,
}

/// What's using the microphones and the cameras, as the data program last said.
#[derive(Default)]
pub struct DeviceUses {
    pub microphones: Vec<DeviceUse>,
    pub cameras: Vec<DeviceUse>,
}

impl DeviceUses {
    /// Reads them from the data program's `privacy`, which has what's using the screen too.
    fn from_data(data: &serde_json::Value) -> Self {
        let of = |kind: &str| {
            let uses = data["uses"].as_array().into_iter().flatten();
            uses.filter(|one| one["kind"] == kind)
                .map(|one| DeviceUse {
                    app: one["app"]["name"].as_str().unwrap_or_default().to_owned(),
                    app_id: one["app"]["id"].as_str().map(str::to_owned),
                    pid: one["app"]["pid"]
                        .as_i64()
                        .and_then(|pid| pid.try_into().ok()),
                    device: one["target"]["name"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    since: one["since"].as_u64().unwrap_or_default(),
                    muted: one["muted"] == true || one["deviceMuted"] == true,
                })
                .collect()
        };
        Self {
            microphones: of("microphone"),
            cameras: of("camera"),
        }
    }
}

impl DataProgram {
    /// What's using the microphones and the cameras.
    pub fn uses(&self) -> &DeviceUses {
        &self.uses
    }

    /// What it said for bento's own shell before the shell was there, in order.
    pub fn take_early(&mut self) -> Vec<String> {
        std::mem::take(&mut self.early)
    }
}

struct Running {
    child: Child,
    stdin: ChildStdin,
    /// Whether it was started for a session without bento's own shell.
    no_shell: bool,
    /// What reads what it says.
    reader: RegistrationToken,
    /// The casts it was told of last, for it to hear of them only as they change.
    casts: serde_json::Value,
    /// How long it was told to keep the usage history, once it was.
    usage_history: Option<Option<u16>>,
}

impl Drop for DataProgram {
    fn drop(&mut self) {
        if let Some(mut running) = self.running.take() {
            let _ = running.child.kill();
            let _ = running.child.wait();
        }
    }
}

impl State {
    /// Tells the data program of the screencasts as they change, and how long to keep the usage
    /// history: it finds out what's behind the casts, and keeps the history of what used the
    /// screen, along with the microphones and the cameras.
    pub fn tell_data_program_casts(&mut self) {
        let days = self.niri.config.borrow().privacy.usage_history();
        let Some(running) = &mut self.niri.data_program.running else {
            return;
        };
        if running.usage_history != Some(days) {
            running.usage_history = Some(days);
            self.niri
                .data_command(&serde_json::json!({ "cmd": "usage-history", "days": days }));
        }
        let casts = crate::ipc::read::casts(self);
        let casts: Vec<_> = casts
            .into_values()
            .map(|cast| {
                serde_json::json!({
                    "session": cast.session_id,
                    "target": self.niri.cast_target_for_data(&cast.target),
                    "active": cast.active,
                    "stoppable": cast.kind != bento_ipc::CastKind::WlrScreencopy,
                    "pid": cast.pid,
                    "node": cast.pw_node_id,
                })
            })
            .collect();
        let casts = serde_json::Value::Array(casts);
        let Some(running) = &mut self.niri.data_program.running else {
            return;
        };
        if running.casts != casts {
            running.casts = casts.clone();
            self.niri
                .data_command(&serde_json::json!({ "cmd": "casts", "casts": casts }));
        }
    }
}

impl Niri {
    /// What a cast shows, as people know it: a monitor's connector and model, or a window's title
    /// and app.
    fn cast_target_for_data(&self, target: &CastTarget) -> serde_json::Value {
        match target {
            CastTarget::Nothing => serde_json::Value::Null,
            CastTarget::Output { name } => {
                let output = self.output_by_name_match(name);
                let model = output
                    .and_then(|output| output.user_data().get::<niri_config::OutputName>())
                    .and_then(|name| name.model.clone());
                serde_json::json!({ "type": "monitor", "name": name, "model": model })
            }
            CastTarget::Window { id } => {
                let mut windows = self.layout.windows();
                let window = windows.find(|(_, mapped)| mapped.id().get() == *id);
                let (title, app_id) = window
                    .map(|(_, mapped)| {
                        crate::utils::with_toplevel_role(mapped.toplevel(), |role| {
                            (role.title.clone(), role.app_id.clone())
                        })
                    })
                    .unwrap_or_default();
                serde_json::json!({ "type": "window", "title": title, "appId": app_id })
            }
        }
    }

    /// Starts the data program, or starts it over when bento's own shell was turned on or off.
    pub fn update_data_program(&mut self) {
        // Tests reload the config without a data program.
        if cfg!(test) {
            return;
        }
        let no_shell = !self
            .config
            .borrow()
            .shell
            .as_ref()
            .is_some_and(|shell| shell.built_in());
        if no_shell {
            self.data_program.early.clear();
        }
        if let Some(running) = &self.data_program.running {
            if running.no_shell == no_shell {
                return;
            }
            self.stop_data_program();
        }
        if self.data_program.retry.is_none() {
            self.start_data_program(no_shell);
        }
    }

    /// Tells the data program to do `command`, if it runs.
    pub fn data_command(&mut self, command: &serde_json::Value) {
        let Some(running) = &mut self.data_program.running else {
            return;
        };
        // If it went, its output ends too, which starts it again.
        let _ = writeln!(running.stdin, "{command}");
    }

    /// Whether the data program runs, for bento's own shell.
    pub fn serves_shell(&self) -> bool {
        let running = self.data_program.running.as_ref();
        running.is_some_and(|running| !running.no_shell)
    }

    /// Changes the focused monitor's brightness by `by`, from -1 to 1. Its model and serial
    /// number find it where ddcutil doesn't say its connector.
    pub fn step_brightness(&mut self, by: f64) {
        let name = self
            .current_output()
            .and_then(|o| o.user_data().get::<niri_config::OutputName>())
            .cloned();
        self.data_command(&serde_json::json!({
            "cmd": "brightness-step",
            "output": name.as_ref().map(|n| &n.connector),
            "model": name.as_ref().and_then(|n| n.model.as_ref()),
            "serial": name.as_ref().and_then(|n| n.serial.as_ref()),
            "by": by,
        }));
    }

    /// Changes how bright the keyboard's backlight is by `by`, from -1 to 1.
    pub fn step_keyboard_backlight(&mut self, by: f64) {
        self.data_command(&serde_json::json!({ "cmd": "keyboard-backlight-step", "by": by }));
    }

    /// Turns the keyboard's backlight off, or back on.
    pub fn toggle_keyboard_backlight(&mut self) {
        self.data_command(&serde_json::json!({ "cmd": "keyboard-backlight-toggle" }));
    }

    /// Changes the volume of the default device of `kind`, `"output"` or `"input"`, by `by`.
    pub fn step_volume(&mut self, kind: &str, by: f64) {
        self.data_command(&serde_json::json!({ "cmd": "volume-step", "kind": kind, "by": by }));
    }

    /// Mutes or unmutes the default device of `kind`.
    pub fn toggle_mute(&mut self, kind: &str) {
        self.data_command(&serde_json::json!({ "cmd": "mute-toggle", "kind": kind }));
    }

    /// Asks the player the shell shows to `action`: `PlayPause`, `Next`, `Previous` or `Stop`.
    pub fn media_key(&mut self, action: &str) {
        self.data_command(&serde_json::json!({ "cmd": "media-key", "action": action }));
    }

    fn start_data_program(&mut self, no_shell: bool) {
        let mut command = crate::utils::spawning::kept("bento-services");
        if no_shell {
            command.arg("--no-shell");
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            // Without bento-services installed there's nothing to start again: the config's next
            // reload tries once more.
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                warn!(
                    "bento-services isn't installed: without it, bento's own shell has no sound, \
                     notifications or tray, and the volume, brightness and media actions do nothing"
                );
                return;
            }
            Err(err) => {
                warn!("error starting the data program: {err:?}");
                self.retry_data_program();
                return;
            }
        };
        let (Some(stdout), Some(stdin)) = (child.stdout.take(), child.stdin.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            self.retry_data_program();
            return;
        };
        // A file reads from a shared reference, which the event loop gives.
        let stdout = std::fs::File::from(std::os::fd::OwnedFd::from(stdout));
        let _ = smithay::reexports::rustix::fs::fcntl_setfl(
            &stdout,
            smithay::reexports::rustix::fs::OFlags::NONBLOCK,
        );

        let mut pending: Vec<u8> = Vec::new();
        let source = Generic::new(stdout, Interest::READ, Mode::Level);
        let reader = self
            .event_loop
            .insert_source(source, move |_, stdout, state| {
                let mut chunk = [0; 16384];
                let mut ended = false;
                loop {
                    match (&**stdout).read(&mut chunk) {
                        Ok(0) => {
                            ended = true;
                            break;
                        }
                        Ok(n) => pending.extend_from_slice(&chunk[..n]),
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(_) => {
                            ended = true;
                            break;
                        }
                    }
                }
                while let Some(end) = pending.iter().position(|b| *b == b'\n') {
                    let line: Vec<u8> = pending.drain(..=end).collect();
                    state.niri.data_line(&String::from_utf8_lossy(&line));
                }
                if ended {
                    state.niri.data_program_ended();
                }
                state.niri.queue_redraw_all();
                Ok(if ended {
                    PostAction::Remove
                } else {
                    PostAction::Continue
                })
            });
        let reader = match reader {
            Ok(reader) => reader,
            Err(err) => {
                warn!("error reading the data program: {err:?}");
                let _ = child.kill();
                let _ = child.wait();
                self.retry_data_program();
                return;
            }
        };
        self.reset_authentication();
        self.data_program.running = Some(Running {
            child,
            stdin,
            no_shell,
            reader,
            // It starts knowing of none.
            casts: serde_json::json!([]),
            usage_history: None,
        });
        if let Some(scene) = &self.scene {
            scene.data_ready();
        }
    }

    /// Stops the data program for a restart, once it left what the next one goes on with, like
    /// the clipboard's history.
    pub(crate) fn hand_over_data_program(&mut self) {
        // The restart waits for it.
        const TIMEOUT: Duration = Duration::from_secs(1);
        // Without bento's own shell, it has nothing to leave.
        let asked = self
            .data_program
            .running
            .as_ref()
            .is_some_and(|running| !running.no_shell);
        if asked {
            self.data_command(&serde_json::json!({ "cmd": "hand-over" }));
            let deadline = Instant::now() + TIMEOUT;
            while let Some(running) = &mut self.data_program.running {
                if !matches!(running.child.try_wait(), Ok(None)) {
                    break;
                }
                if Instant::now() > deadline {
                    warn!("bento-services didn't hand over the clipboard's history");
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        self.stop_data_program();
    }

    fn stop_data_program(&mut self) {
        if let Some(mut running) = self.data_program.running.take() {
            self.event_loop.remove(running.reader);
            let _ = running.child.kill();
            let _ = running.child.wait();
        }
    }

    /// The data program's output ended: it went, and starts again in a few seconds.
    fn data_program_ended(&mut self) {
        // Nobody knows of them until it's back.
        self.data_program.uses = DeviceUses::default();
        // Its reader removes itself.
        if let Some(mut running) = self.data_program.running.take() {
            let _ = running.child.kill();
            let _ = running.child.wait();
        }
        self.reset_authentication();
        self.retry_data_program();
    }

    fn retry_data_program(&mut self) {
        if self.data_program.retry.is_some() {
            return;
        }
        let timer = Timer::from_duration(RETRY);
        let token = self.event_loop.insert_source(timer, |_, _, state| {
            state.niri.data_program.retry = None;
            state.niri.update_data_program();
            TimeoutAction::Drop
        });
        self.data_program.retry = token.ok();
    }

    /// A line the data program said: what bento's actions changed goes to the IPC's subscribers,
    /// and the rest to bento's own shell, with the brightness and the keyboard's backlight that
    /// changed, which its indicators show. Those are events rather than state, which the shell
    /// keeps and hands a shell loaded again. The shell tells a changed volume from the devices.
    fn data_line(&mut self, line: &str) {
        let Ok(data) = serde_json::from_str::<serde_json::Value>(line) else {
            return;
        };
        if self.authentication_data(&data) {
            return;
        }
        let event = match data["type"].as_str() {
            Some("brightness-stepped") => Some(Event::BrightnessChanged {
                display: data["id"].as_str().unwrap_or_default().to_owned(),
                label: data["label"].as_str().unwrap_or_default().to_owned(),
                value: data["value"].as_f64().unwrap_or_default(),
            }),
            Some("keyboard-backlight-stepped") => Some(Event::KeyboardBacklightChanged {
                value: data["value"].as_f64().unwrap_or_default(),
            }),
            Some("volume-stepped") => Some(Event::VolumeChanged {
                device: data["name"].as_str().unwrap_or_default().to_owned(),
                input: data["kind"] == "input",
                volume: data["volume"].as_f64().unwrap_or_default(),
                muted: data["muted"].as_bool().unwrap_or_default(),
            }),
            _ => None,
        };
        if let Some(event) = event {
            let shown = !matches!(event, Event::VolumeChanged { .. });
            if let Some(server) = &mut self.ipc_server {
                server.send_event(event);
            }
            if let Some(scene) = self.scene.as_mut().filter(|_| shown) {
                scene.data_event(&data);
            }
            return;
        }
        if data["type"] == "time-zone" {
            // The C library, which the shell's clock reads the time through, keeps the zone it
            // started with until it's told to look again.
            unsafe { tzset() };
            if let Some(scene) = &self.scene {
                scene.data_event(&data);
            }
            return;
        }
        if data["type"] == "stop-cast" {
            if let Some(session) = data["session"].as_u64() {
                self.stop_cast(session.into());
            }
            return;
        }
        if data["type"] == "privacy" {
            self.data_program.uses = DeviceUses::from_data(&data);
        }
        let for_shell = self.serves_shell();
        match &mut self.scene {
            Some(scene) => scene.data_line(line),
            None if for_shell => {
                let early = &mut self.data_program.early;
                if early.len() == KEPT {
                    early.remove(0);
                }
                early.push(line.to_owned());
            }
            None => (),
        }
    }
}
