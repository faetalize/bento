//! Screenshots and screen recordings, which the user's own tools take: `screenshot` runs the
//! screenshot command and `toggle-screen-recording` the screen recording command, which System in
//! bento Settings sets (`screenshot-tool` and `screen-recorder` in the config). Where one isn't
//! set, waytator does it if it's installed; with neither, Settings opens on System to set one.
//!
//! bento doesn't take screenshots or record the screen itself: its own screenshot screen and
//! `screenshot-screen` and `screenshot-window` are deprecated.

use std::path::Path;

use anyhow::Context as _;
use niri_config::edit::{Document, Value};
use niri_config::{Config, ShellSettings, TilingOption};

use crate::niri::State;
use crate::utils::spawning::{spawn, spawn_sh, CHILD_ENV};

/// What runs where the config sets no command and waytator is installed: whether it opens its
/// editor after is waytator's own preference.
const WAYTATOR_SCREENSHOT: &str = "waytator --screenshot";
const WAYTATOR_RECORDING: &str = "waytator --record";

/// The control center's deprecated settings in the shell's settings file: its commands, which
/// [`move_capture_settings`] moves to the config, and its notifications, which nothing reads.
const OLD_BLOCK: &str = "control-center";
const OLD_COMMANDS: [(&str, &str); 2] = [
    ("screenshot-command", "screenshot-tool"),
    ("record-command", "screen-recorder"),
];
const OLD_NOTIFICATIONS: [&str; 4] = [
    "screenshot-notification",
    "screenshot-notification-body",
    "record-notification",
    "record-notification-body",
];

impl State {
    /// Takes a screenshot with the screenshot command.
    pub fn take_screenshot(&mut self) {
        match self.capture_command(Capture::Screenshot) {
            Some(line) => {
                let token = self.niri.launch_token();
                spawn_sh(line, Some(token));
            }
            None => open_system_settings(),
        }
    }

    /// Runs the screen recording command, which starts a recording or stops the one going: bento
    /// only runs it, and the command itself toggles, as waytator does when it's run again, or a
    /// line like `pkill -INT -x wf-recorder || wf-recorder -f ~/Videos/recording.mp4`.
    pub fn toggle_screen_recording(&mut self) {
        match self.capture_command(Capture::Recording) {
            Some(line) => {
                let token = self.niri.launch_token();
                spawn_sh(line, Some(token));
            }
            None => open_system_settings(),
        }
    }

    /// The command for `capture`: the config's, or waytator's where it has none.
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

/// Moves the control center's deprecated capture commands, `screenshot-command` and
/// `record-command` in the shell's settings file at `shell_file`, to `screenshot-tool` and
/// `screen-recorder` in the config file at `config_file`, where Settings shows them, and takes them
/// and the control center's capture notifications out of the shell's file. A command `config`
/// already has stays, and the control center's is dropped. Returns whether the config file changed.
///
/// It runs as bento starts, so a config from before these were bento's moves over once, whenever
/// that is.
pub fn move_capture_settings(
    config: &Config,
    config_file: &Path,
    shell_file: &Path,
) -> anyhow::Result<bool> {
    let shell_text = match std::fs::read_to_string(shell_file) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err).with_context(|| format!("error reading {shell_file:?}")),
    };
    let written = ShellSettings::parse(&shell_text)
        .with_context(|| format!("error reading {shell_file:?}"))?
        .of(OLD_BLOCK);
    let old = |setting: &str| written.iter().rev().find(|(name, _)| name == setting);
    let olds = OLD_COMMANDS.iter().map(|(name, _)| *name);
    if !olds
        .chain(OLD_NOTIFICATIONS)
        .any(|setting| old(setting).is_some())
    {
        return Ok(false);
    }

    let mut moved = false;
    let mut config_doc = Document::parse(std::fs::read_to_string(config_file)?)?;
    for (from, to) in OLD_COMMANDS {
        let has = match to {
            "screenshot-tool" => config.screenshot_tool.0.is_some(),
            _ => config.screen_recorder.0.is_some(),
        };
        let line = old(from).and_then(|(_, values)| match values.first() {
            Some(TilingOption::String(line)) => Some(line.trim().to_owned()),
            _ => None,
        });
        if let Some(line) = line.filter(|line| !line.is_empty() && !has) {
            config_doc.set(&[to], vec![Value::Str(line)]);
            moved = true;
        }
    }
    // The config first: should writing the shell's file fail, the commands are in both, and the
    // config's count.
    if moved {
        std::fs::write(config_file, config_doc.text())
            .with_context(|| format!("error writing {config_file:?}"))?;
    }
    let mut shell_doc = Document::parse(shell_text)?;
    let olds = OLD_COMMANDS.iter().map(|(name, _)| *name);
    for setting in olds.chain(OLD_NOTIFICATIONS) {
        while shell_doc.remove(&[OLD_BLOCK, setting]) {}
    }
    std::fs::write(shell_file, shell_doc.text())
        .with_context(|| format!("error writing {shell_file:?}"))?;
    Ok(moved)
}

/// Opens bento Settings on System, where the capture commands are set.
fn open_system_settings() {
    spawn(vec!["bento-settings", "system"], None);
}

/// Whether a program called `name` is on the `$PATH` the commands bento runs get: the config's
/// `environment {}` one where it sets one, or bento's own.
fn on_path(name: &str) -> bool {
    let set = CHILD_ENV
        .read()
        .unwrap()
        .0
        .iter()
        .rev()
        .find(|var| var.name == "PATH")
        .map(|var| var.value.clone());
    let path = match set {
        Some(Some(path)) => std::ffi::OsString::from(path),
        // Unset for them.
        Some(None) => return false,
        None => match std::env::var_os("PATH") {
            Some(path) => path,
            None => return false,
        },
    };
    std::env::split_paths(&path).any(|dir| {
        std::fs::metadata(dir.join(name)).is_ok_and(|meta| {
            use std::os::unix::fs::PermissionsExt as _;
            meta.is_file() && meta.permissions().mode() & 0o111 != 0
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The config and shell files in a folder of their own, with `config` and `shell` in them.
    fn files(config: &str, shell: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "bento-capture-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let (config_file, shell_file) = (dir.join("config.kdl"), dir.join("shell.kdl"));
        std::fs::write(&config_file, config).unwrap();
        std::fs::write(&shell_file, shell).unwrap();
        (config_file, shell_file)
    }

    #[test]
    fn the_control_centers_commands_move_to_the_config_once() {
        let shell = "control-center {\n    screenshot-command \"grim\"\n    \
                     screenshot-notification \"Shot\"\n    record-command \"wf-recorder\"\n}\n\
                     taskbar {\n    height 48\n}\n";
        let (config_file, shell_file) = files("// mine\nprefer-no-csd\n", shell);
        let config = Config::parse_mem("prefer-no-csd").unwrap();
        assert!(move_capture_settings(&config, &config_file, &shell_file).unwrap());

        let moved = Config::parse_mem(&std::fs::read_to_string(&config_file).unwrap()).unwrap();
        assert_eq!(moved.screenshot_tool.0.as_deref(), Some("grim"));
        assert_eq!(moved.screen_recorder.0.as_deref(), Some("wf-recorder"));
        assert!(std::fs::read_to_string(&config_file)
            .unwrap()
            .contains("// mine"));
        let left = std::fs::read_to_string(&shell_file).unwrap();
        assert!(
            !left.contains("command") && !left.contains("notification"),
            "{left}"
        );
        assert!(left.contains("height 48"), "{left}");

        // Again, there's nothing to move.
        assert!(!move_capture_settings(&moved, &config_file, &shell_file).unwrap());
    }

    #[test]
    fn a_command_the_config_has_stays() {
        let shell = "control-center {\n    screenshot-command \"grim\"\n}\n";
        let (config_file, shell_file) = files("screenshot-tool \"flameshot gui\"\n", shell);
        let config = Config::parse_mem("screenshot-tool \"flameshot gui\"").unwrap();
        assert!(!move_capture_settings(&config, &config_file, &shell_file).unwrap());
        let kept = Config::parse_mem(&std::fs::read_to_string(&config_file).unwrap()).unwrap();
        assert_eq!(kept.screenshot_tool.0.as_deref(), Some("flameshot gui"));
        let left = std::fs::read_to_string(&shell_file).unwrap();
        assert!(!left.contains("grim"), "{left}");
    }
}
