//! The shell: the program the config names with `shell`, which bento starts with a private
//! Wayland connection of its own and starts again when it exits.

use std::collections::VecDeque;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use calloop::channel::{self, Sender};
use calloop::timer::{TimeoutAction, Timer};
use calloop::LoopHandle;
use niri_config::edit::{Document, Value};
use smithay::reexports::wayland_server::backend::{ClientId, DisconnectReason};
use smithay::reexports::wayland_server::{Client, DisplayHandle};

use crate::niri::{ClientState, State};
use crate::protocols::bento_shell::ShellStyle;
use crate::utils::spawning::spawn_with_wayland_socket;

/// How long bento waits before starting the shell again after it exits.
const RESTART_DELAY: Duration = Duration::from_secs(1);

/// bento stops starting a shell that exits this many times within `CRASH_WINDOW`.
const MAX_STARTS: usize = 5;
const CRASH_WINDOW: Duration = Duration::from_secs(60);

pub struct Shell {
    command: Vec<String>,
    client: Option<Client>,
    /// When the shell was last started, to stop starting one that keeps exiting.
    starts: VecDeque<Instant>,
    /// Told the shell's client when it disconnects.
    exited: Sender<ClientId>,
    /// The style last sent to the shell.
    style: Option<ShellStyle>,
}

impl Shell {
    pub fn new(event_loop: &LoopHandle<'static, State>) -> Self {
        let (exited, channel) = channel::channel();
        event_loop
            .insert_source(channel, |event, _, state| {
                if let channel::Event::Msg(id) = event {
                    state.niri.shell_exited(id);
                }
            })
            .unwrap();

        Self {
            command: Vec::new(),
            client: None,
            starts: VecDeque::new(),
            exited,
            style: None,
        }
    }

    pub fn client(&self) -> Option<&Client> {
        self.client.as_ref()
    }

    /// Whether the client is the shell.
    pub fn is_shell(client: &Client) -> bool {
        client
            .get_data::<ClientState>()
            .is_some_and(|data| data.shell.is_some())
    }

    /// Starts the shell with this command, replacing a running one if the command changed.
    pub fn set_command(&mut self, display: &DisplayHandle, command: Vec<String>) {
        if command == self.command && self.client.is_some() {
            return;
        }

        self.command = command;
        self.starts.clear();

        if let Some(client) = self.client.take() {
            // Its disconnection is for an old client by then, so it won't start another.
            display
                .backend_handle()
                .kill_client(client.id(), DisconnectReason::ConnectionClosed);
        }

        self.start(display);
    }

    fn start(&mut self, display: &DisplayHandle) {
        if self.command.is_empty() {
            return;
        }

        let now = Instant::now();
        while self
            .starts
            .front()
            .is_some_and(|start| now.duration_since(*start) > CRASH_WINDOW)
        {
            self.starts.pop_front();
        }
        if self.starts.len() >= MAX_STARTS {
            warn!(
                "the shell exited {MAX_STARTS} times within {}s, not starting it again",
                CRASH_WINDOW.as_secs()
            );
            return;
        }
        self.starts.push_back(now);

        let (ours, theirs) = match UnixStream::pair() {
            Ok(pair) => pair,
            Err(err) => {
                warn!("error making the shell's connection: {err:?}");
                return;
            }
        };

        let data = Arc::new(ClientState {
            compositor_state: Default::default(),
            can_view_decoration_globals: false,
            primary_selection_disabled: false,
            restricted: false,
            clipboard_control: true,
            credentials_unknown: false,
            shell: Some(self.exited.clone()),
        });
        let client = match display.clone().insert_client(ours, data) {
            Ok(client) => client,
            Err(err) => {
                warn!("error inserting the shell's client: {err:?}");
                return;
            }
        };

        self.client = Some(client);
        spawn_with_wayland_socket(self.command.clone(), theirs.into());
    }
}

impl crate::niri::Niri {
    /// The module bento's own shell starts from, as the config names it, and where it comes
    /// from: `bento:shells/<name>` for one of bento's own, or the file's path.
    pub fn shell_entry(&self) -> (String, bento_ipc::ShellSource) {
        let config = self.config.borrow();
        let shell = config.shell.clone().unwrap_or_default();
        match shell.script() {
            niri_config::ShellScript::BuiltIn(name) => (
                format!("bento:shells/{name}"),
                bento_ipc::ShellSource::BuiltIn { name },
            ),
            niri_config::ShellScript::File(path) => {
                let path = crate::utils::expand_home(&path)
                    .ok()
                    .flatten()
                    .unwrap_or(path);
                let path = path.to_string_lossy().into_owned();
                (path.clone(), bento_ipc::ShellSource::File { path })
            }
        }
    }

    /// The gaps between windows, the corner radius the config gives every window, and how
    /// bento animates.
    pub fn shell_style(&self) -> ShellStyle {
        let config = self.config.borrow();
        let radius = config
            .window_rules
            .iter()
            .filter(|rule| rule.matches.is_empty() && rule.excludes.is_empty())
            .filter_map(|rule| rule.geometry_corner_radius)
            .next_back()
            .map_or(0., |radius| f64::from(radius.top_left));
        ShellStyle {
            gaps: config.layout.gaps,
            corner_radius: radius,
            animations: !config.animations.off,
            slowdown: config.animations.slowdown,
        }
    }

    /// Starts the shell the config names, or replaces the running one, and tells it the style.
    pub fn update_shell(&mut self) {
        let command = self
            .config
            .borrow()
            .shell
            .as_ref()
            .map(|shell| shell.program().to_vec())
            .unwrap_or_default();
        let display = self.display_handle.clone();
        self.shell.set_command(&display, command);
        // The data program does bento's own actions whatever the shell, and all bento's own shell
        // shows when that's on.
        self.update_data_program();

        let style = self.shell_style();
        if self.shell.style != Some(style) {
            self.shell.style = Some(style);
            self.bento_shell_state.send_style(style);
        }
    }

    fn shell_exited(&mut self, id: ClientId) {
        if self.shell.client.as_ref().is_none_or(|c| c.id() != id) {
            return;
        }
        self.shell.client = None;

        warn!("the shell exited, starting it again");
        let timer = Timer::from_duration(RESTART_DELAY);
        self.event_loop
            .insert_source(timer, |_, _, state| {
                if state.niri.shell.client.is_none() {
                    let display = state.niri.display_handle.clone();
                    state.niri.shell.start(&display);
                }
                TimeoutAction::Drop
            })
            .unwrap();
    }
}

/// Rewrites the retired `shell "bento-shell"` in the config file at `config_file` to what it
/// stands for now: `shell { built-in }`, bento's own shell, keeping the section's other settings
/// and comments. A `built-in false` there stays, and the program's name goes either way. Returns
/// whether the file changed.
///
/// It runs as bento starts, so a config from before bento drew its own shell is cleaned up once,
/// whenever that is. A `shell "bento-shell"` in an included file is left for the config to read
/// the same way.
pub fn retire_bento_shell(config_file: &Path) -> anyhow::Result<bool> {
    let text = std::fs::read_to_string(config_file)
        .with_context(|| format!("error reading {config_file:?}"))?;
    let mut doc = Document::parse(text)?;
    let names_retired = doc
        .get(&["shell"])
        .is_some_and(|node| match node.args.first() {
            Some(Value::Str(program)) => niri_config::Shell::is_retired(program),
            _ => false,
        });
    if !names_retired {
        return Ok(false);
    }

    doc.set(&["shell"], Vec::new());
    if doc.get(&["shell", "built-in"]).is_none() {
        doc.set(&["shell", "built-in"], Vec::new());
    }
    std::fs::write(config_file, doc.text())
        .with_context(|| format!("error writing {config_file:?}"))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The config file in a folder of its own, with `text` in it.
    fn file(text: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bento-retire-shell-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.kdl");
        std::fs::write(&path, text).unwrap();
        path
    }

    fn rewritten(text: &str) -> (bool, String) {
        let path = file(text);
        let changed = retire_bento_shell(&path).unwrap();
        (changed, std::fs::read_to_string(&path).unwrap())
    }

    #[test]
    fn the_retired_shell_becomes_bentos_own_once() {
        let old =
            "// The shell.\nshell \"bento-shell\" {\n    // built-in\n    script \"windows\"\n}\n";
        let (changed, text) = rewritten(old);
        assert!(changed);
        assert_eq!(
            text,
            "// The shell.\nshell {\n    // built-in\n    script \"windows\"\n    built-in\n}\n"
        );
        let config = niri_config::Config::parse_mem(&text).unwrap();
        let shell = config.shell.unwrap();
        assert!(shell.command.is_empty());
        assert!(shell.built_in());

        // Once is enough.
        let path = file(&text);
        assert!(!retire_bento_shell(&path).unwrap());
    }

    #[test]
    fn the_retired_shell_on_its_own_line_and_by_path() {
        let (changed, text) = rewritten("shell \"/usr/local/bin/bento-shell\"\n");
        assert!(changed);
        assert_eq!(text, "shell {\n    built-in\n}\n");
    }

    #[test]
    fn built_in_false_stays_off() {
        let (changed, text) = rewritten("shell \"bento-shell\" {\n    built-in false\n}\n");
        assert!(changed);
        assert_eq!(text, "shell {\n    built-in false\n}\n");
    }

    #[test]
    fn other_shells_are_left_alone() {
        for config in [
            "shell \"my-shell\"\n",
            "shell {\n    built-in\n}\n",
            "prefer-no-csd\n",
        ] {
            assert_eq!(rewritten(config), (false, String::from(config)));
        }
    }
}
