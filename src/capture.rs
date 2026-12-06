//! Screenshots and screen recordings, which the user's own tools take: `screenshot` runs the
//! screenshot tool and `toggle-screen-recording` the screen recorder, the commands System in
//! bento Settings sets (`screenshot-tool` and `screen-recorder` in the config). Where one isn't
//! set, waytator does it if it's installed; with neither, Settings opens on System to set one.
//!
//! bento doesn't take screenshots or record the screen itself: its own screenshot screen and
//! `screenshot-screen` and `screenshot-window` are deprecated.

use crate::niri::State;
use crate::utils::spawning::{spawn, spawn_recorder, spawn_sh};

/// What runs where the config sets no tool and waytator is installed: whether it opens its editor
/// after is waytator's own preference.
const WAYTATOR_SCREENSHOT: &str = "waytator --screenshot";
const WAYTATOR_RECORDING: &str = "waytator --record";

/// What the user set before the commands were bento's: the control center's own settings in the
/// shell's file, which still count until they're set on System.
const OLD_BLOCK: &str = "control-center";
const OLD_SCREENSHOT: &str = "screenshot-command";
const OLD_RECORDING: &str = "record-command";

impl State {
    /// Takes a screenshot with the screenshot tool.
    pub fn take_screenshot(&mut self) {
        match self.capture_command(Capture::Screenshot) {
            Some(line) => {
                let token = self.niri.launch_token();
                spawn_sh(line, Some(token));
            }
            None => open_system_settings(),
        }
    }

    /// Starts recording the screen with the screen recorder, or stops the recording bento
    /// started. A recorder that stops itself when it's run again, like waytator, is run again:
    /// the one bento started has ended by then.
    pub fn toggle_screen_recording(&mut self) {
        if let Some(recorder) = self.niri.recorder.take() {
            if recorder.running() {
                recorder.stop();
                return;
            }
        }
        match self.capture_command(Capture::Recording) {
            Some(line) => match spawn_recorder(&line) {
                Ok(recorder) => self.niri.recorder = Some(recorder),
                Err(err) => warn!("error starting the screen recorder {line:?}: {err:?}"),
            },
            None => open_system_settings(),
        }
    }

    /// The command for `capture`: the config's, the control center's from before, or waytator's.
    fn capture_command(&self, capture: Capture) -> Option<String> {
        let config = self.niri.config.borrow();
        let set = match capture {
            Capture::Screenshot => &config.screenshot_tool.0,
            Capture::Recording => &config.screen_recorder.0,
        };
        if let Some(line) = set
            .as_deref()
            .map(str::trim)
            .filter(|line| !line.is_empty())
        {
            return Some(line.to_owned());
        }
        drop(config);
        let old = match capture {
            Capture::Screenshot => OLD_SCREENSHOT,
            Capture::Recording => OLD_RECORDING,
        };
        let written = self.niri.scene.as_ref().and_then(|scene| {
            let line = scene.written_setting(OLD_BLOCK, old)?;
            let line = line.trim();
            (!line.is_empty()).then(|| line.to_owned())
        });
        if let Some(line) = written {
            warn!(
                "the control center's {old} is deprecated: set it on System in bento Settings, \
                 which the control center's button uses too"
            );
            return Some(line);
        }
        on_path("waytator").then(|| {
            String::from(match capture {
                Capture::Screenshot => WAYTATOR_SCREENSHOT,
                Capture::Recording => WAYTATOR_RECORDING,
            })
        })
    }
}

#[derive(Clone, Copy)]
enum Capture {
    Screenshot,
    Recording,
}

/// Opens bento Settings on System, where the screenshot tool and the screen recorder are set.
fn open_system_settings() {
    spawn(vec!["bento-settings", "system"], None);
}

/// Whether a program called `name` is on `$PATH`.
fn on_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| {
            let file = dir.join(name);
            std::fs::metadata(&file).is_ok_and(|meta| {
                use std::os::unix::fs::PermissionsExt as _;
                meta.is_file() && meta.permissions().mode() & 0o111 != 0
            })
        })
    })
}
