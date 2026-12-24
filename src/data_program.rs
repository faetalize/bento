//! The data program, `bento-services`: it reads the sound devices, the displays' brightness,
//! what's playing and the rest, and does what bento's shell and bento's own actions ask of it, a
//! JSON object a line each way.
//!
//! bento keeps it running whatever shell runs. With bento's own shell it does all the shell shows.
//! Without it, it's started with `--no-shell` and does only what bento's actions need, the
//! brightness, the keyboard's backlight, the sound and what plays, so it takes nothing from
//! another shell, like the notifications or the tray.

use std::io::{Read as _, Write as _};
use std::process::{Child, ChildStdin};
use std::time::{Duration, Instant};

use bento_ipc::Event;
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{Interest, Mode, PostAction, RegistrationToken};

use crate::niri::Niri;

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
}

impl DataProgram {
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
}

impl Drop for DataProgram {
    fn drop(&mut self) {
        if let Some(mut running) = self.running.take() {
            let _ = running.child.kill();
            let _ = running.child.wait();
        }
    }
}

impl Niri {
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
        self.data_program.running = Some(Running {
            child,
            stdin,
            no_shell,
            reader,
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
        // Its reader removes itself.
        if let Some(mut running) = self.data_program.running.take() {
            let _ = running.child.kill();
            let _ = running.child.wait();
        }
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
        let for_shell = self
            .data_program
            .running
            .as_ref()
            .is_some_and(|running| !running.no_shell);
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
