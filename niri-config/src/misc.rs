use crate::appearance::{Color, WorkspaceShadow, WorkspaceShadowPart, DEFAULT_BACKDROP_COLOR};
use crate::utils::{Flag, MergeWith};
use crate::FloatOrInt;

#[derive(knuffel::Decode, Debug, Clone, PartialEq, Eq)]
pub struct SpawnAtStartup {
    #[knuffel(arguments)]
    pub command: Vec<String>,
}

#[derive(knuffel::Decode, Debug, Clone, PartialEq, Eq)]
pub struct SpawnShAtStartup {
    #[knuffel(argument)]
    pub command: String,
}

/// The shell: the program bento starts with a private connection of its own, and starts again
/// when it exits, and what bento's own shell is set to. No arguments means no program.
#[derive(knuffel::Decode, Debug, Default, Clone, PartialEq, Eq)]
pub struct Shell {
    /// The program, as written. Use [`Shell::program`], which leaves out the retired
    /// `bento-shell`.
    #[knuffel(arguments)]
    pub command: Vec<String>,
    /// Whether bento draws its own shell, the scene: its bar, control center, notifications and
    /// launcher. It's on top of the program, if the config names one too. A flag that can be
    /// written `built-in false`, the way bento Settings turns it off. Use [`Shell::built_in`],
    /// which takes the retired `bento-shell` for it.
    #[knuffel(child)]
    pub built_in: Option<Flag>,
    /// Which shell bento draws: one of its own by name, `"unix"` or `"windows"`, or a file of
    /// one's own, by its path, with the file of its settings and binds next to it:
    /// `script "~/my-shell.tsx" settings="~/.config/bento/shells/my-shell.kdl"`. bento's own
    /// `"unix"` when it's left out.
    #[knuffel(child)]
    pub script: Option<ShellScriptNode>,
}

/// The `script` node of [`Shell`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellScriptNode {
    /// The shell, as written.
    pub name: String,
    /// The file of a shell file's settings and binds, as written. bento's own shells share
    /// `shell.kdl` next to the config instead.
    pub settings: Option<String>,
}

impl<S: knuffel::traits::ErrorSpan> knuffel::Decode<S> for ShellScriptNode {
    fn decode_node(
        node: &knuffel::ast::SpannedNode<S>,
        ctx: &mut knuffel::decode::Context<S>,
    ) -> Result<Self, knuffel::errors::DecodeError<S>> {
        use knuffel::errors::DecodeError;
        let mut arguments = node.arguments.iter();
        let name: String = match arguments.next() {
            Some(value) => knuffel::traits::DecodeScalar::decode(value, ctx)?,
            None => return Err(DecodeError::missing(node, "the shell's name or path")),
        };
        for value in arguments {
            ctx.emit_error(DecodeError::unexpected(
                &value.literal,
                "argument",
                "a shell is one name or path",
            ));
        }
        if let Some(child) = node.children().next() {
            ctx.emit_error(DecodeError::unexpected(
                child,
                "node",
                "a shell has no children",
            ));
        }
        let mut settings = None;
        for (property, value) in &node.properties {
            if &***property != "settings" {
                ctx.emit_error(DecodeError::unexpected(
                    property,
                    "property",
                    format!("unexpected property `{}`", property.escape_default()),
                ));
                continue;
            }
            if matches!(
                ShellScript::from_config(Some(&name)),
                ShellScript::BuiltIn(_)
            ) {
                ctx.emit_error(DecodeError::unexpected(
                    property,
                    "property",
                    "bento's own shells' settings are always in `shell.kdl` next to this config",
                ));
                continue;
            }
            settings = Some(knuffel::traits::DecodeScalar::decode(value, ctx)?);
        }
        Ok(Self { name, settings })
    }
}

impl Shell {
    /// The program that was bento's shell before bento drew its own, which configs still name.
    pub const RETIRED: &str = "bento-shell";

    /// Whether the config names the retired `bento-shell` program, by its name or a path to it.
    pub fn names_retired(&self) -> bool {
        self.command
            .first()
            .is_some_and(|program| Self::is_retired(program))
    }

    /// Whether `program` is the retired `bento-shell`, by its name or a path to it.
    pub fn is_retired(program: &str) -> bool {
        std::path::Path::new(program)
            .file_name()
            .is_some_and(|name| name == Self::RETIRED)
    }

    /// The program bento starts as the shell, if any: none for the retired `bento-shell`.
    pub fn program(&self) -> &[String] {
        if self.names_retired() {
            &[]
        } else {
            &self.command
        }
    }

    /// Whether bento draws its own shell. Naming the retired `bento-shell` program asks for it,
    /// unless the config turns it off with `built-in false`.
    pub fn built_in(&self) -> bool {
        match &self.built_in {
            Some(flag) => flag.0,
            None => self.names_retired(),
        }
    }

    /// Which shell bento draws.
    pub fn script(&self) -> ShellScript {
        ShellScript::from_config(self.script.as_ref().map(|s| s.name.as_str()))
    }

    /// The file of the shell's settings and binds, with `dir` the folder of the user's config:
    /// bento's own shells share `shell.kdl` there, and a shell file's is the one the config names
    /// next to it, if any, with `~` for the home folder and relative to `dir`.
    pub fn settings_file(&self, dir: &std::path::Path) -> Option<std::path::PathBuf> {
        match self.script() {
            ShellScript::BuiltIn(_) => Some(dir.join("shell.kdl")),
            ShellScript::File(_) => {
                let written = self.script.as_ref()?.settings.as_deref()?;
                let path = std::path::Path::new(written);
                Some(match path.strip_prefix("~") {
                    Ok(rest) => {
                        std::env::home_dir().map_or_else(|| path.to_owned(), |h| h.join(rest))
                    }
                    Err(_) => dir.join(path),
                })
            }
        }
    }
}

/// The file of the shell's settings and binds for the config at `config_path`, as bento Settings
/// finds it: the same file bento reads, which [`shell_settings_path_in`] finds as the config is
/// parsed.
pub fn shell_settings_path(
    config_path: &std::path::Path,
    config: &crate::Config,
) -> Option<std::path::PathBuf> {
    let dir = config_path.parent().unwrap_or(std::path::Path::new(""));
    shell_settings_path_in(dir, config.shell.as_ref())
}

/// The file of the shell's settings and binds for a config read from the folder `dir`, with
/// `shell` its `shell` section: see [`Shell::settings_file`].
pub fn shell_settings_path_in(
    dir: &std::path::Path,
    shell: Option<&Shell>,
) -> Option<std::path::PathBuf> {
    shell.cloned().unwrap_or_default().settings_file(dir)
}

/// Which shell bento draws, the way the config names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellScript {
    /// One of bento's own shells, by name.
    BuiltIn(String),
    /// A shell file, by its path as written, which can start with `~`.
    File(std::path::PathBuf),
}

impl ShellScript {
    /// The shell bento draws when the config names none.
    pub const DEFAULT: &str = "unix";

    /// The shell that `script` names: a path when it has a `/` or a script's extension, one of
    /// bento's own otherwise.
    pub fn from_config(script: Option<&str>) -> Self {
        let script = script.map(str::trim).filter(|s| !s.is_empty());
        match script {
            None => Self::BuiltIn(String::from(Self::DEFAULT)),
            Some(script)
                if script.contains('/')
                    || [".tsx", ".ts", ".jsx", ".js"]
                        .iter()
                        .any(|e| script.ends_with(e)) =>
            {
                Self::File(std::path::PathBuf::from(script))
            }
            Some(name) => Self::BuiltIn(String::from(name)),
        }
    }
}

/// Where the user is, for what depends on it, like the weather.
#[derive(knuffel::Decode, Debug, Default, Clone, PartialEq)]
pub struct Location {
    /// What the place is called, to show.
    #[knuffel(child, unwrap(argument))]
    pub name: Option<String>,
    #[knuffel(child, unwrap(argument))]
    pub latitude: Option<FloatOrInt<-90, 90>>,
    #[knuffel(child, unwrap(argument))]
    pub longitude: Option<FloatOrInt<-180, 180>>,
}

#[derive(Debug, PartialEq)]
pub struct Cursor {
    pub xcursor_theme: String,
    pub xcursor_size: u8,
    pub hide_when_typing: bool,
    pub hide_after_inactive_ms: Option<u32>,
}

impl Default for Cursor {
    fn default() -> Self {
        Self {
            xcursor_theme: String::from("default"),
            xcursor_size: 24,
            hide_when_typing: false,
            hide_after_inactive_ms: None,
        }
    }
}

#[derive(knuffel::Decode, Debug, PartialEq)]
pub struct CursorPart {
    #[knuffel(child, unwrap(argument))]
    pub xcursor_theme: Option<String>,
    #[knuffel(child, unwrap(argument))]
    pub xcursor_size: Option<u8>,
    #[knuffel(child)]
    pub hide_when_typing: Option<Flag>,
    #[knuffel(child, unwrap(argument))]
    pub hide_after_inactive_ms: Option<u32>,
}

impl MergeWith<CursorPart> for Cursor {
    fn merge_with(&mut self, part: &CursorPart) {
        merge_clone!((self, part), xcursor_theme, xcursor_size);
        merge!((self, part), hide_when_typing);
        merge_clone_opt!((self, part), hide_after_inactive_ms);
    }
}

#[derive(knuffel::Decode, Debug, Clone, PartialEq)]
pub struct ScreenshotPath(#[knuffel(argument)] pub Option<String>);

impl Default for ScreenshotPath {
    fn default() -> Self {
        Self(Some(String::from(
            "~/Pictures/Screenshots/Screenshot from %Y-%m-%d %H-%M-%S.png",
        )))
    }
}

/// What `screenshot` or `toggle-screen-recording` runs, with `sh`: `screenshot-tool "flameshot
/// gui"`.
#[derive(knuffel::Decode, Debug, Default, Clone, PartialEq)]
pub struct CaptureCommand(#[knuffel(argument)] pub Option<String>);

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyOverlay {
    pub skip_at_startup: bool,
    /// Read so that configs with it still load: the overlay only ever lists what's bound.
    pub hide_not_bound: bool,
}

#[derive(knuffel::Decode, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyOverlayPart {
    #[knuffel(child)]
    pub skip_at_startup: Option<Flag>,
    #[knuffel(child)]
    pub hide_not_bound: Option<Flag>,
}

impl MergeWith<HotkeyOverlayPart> for HotkeyOverlay {
    fn merge_with(&mut self, part: &HotkeyOverlayPart) {
        merge!((self, part), skip_at_startup, hide_not_bound);
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ConfigNotification {
    pub disable_failed: bool,
}

#[derive(knuffel::Decode, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ConfigNotificationPart {
    #[knuffel(child)]
    pub disable_failed: Option<Flag>,
}

impl MergeWith<ConfigNotificationPart> for ConfigNotification {
    fn merge_with(&mut self, part: &ConfigNotificationPart) {
        merge!((self, part), disable_failed);
    }
}

/// What bento keeps of what apps do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Privacy {
    /// Whether nothing is kept of what used the screen, the microphones and the cameras.
    pub disable_usage_history: bool,
    /// How many days it's kept.
    pub usage_history_days: u16,
}

impl Default for Privacy {
    fn default() -> Self {
        Self {
            disable_usage_history: false,
            usage_history_days: 30,
        }
    }
}

impl Privacy {
    /// How many days the usage history is kept, or nothing when none is.
    pub fn usage_history(&self) -> Option<u16> {
        (!self.disable_usage_history).then_some(self.usage_history_days)
    }
}

#[derive(knuffel::Decode, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PrivacyPart {
    #[knuffel(child)]
    pub disable_usage_history: Option<Flag>,
    #[knuffel(child, unwrap(argument))]
    pub usage_history_days: Option<u16>,
}

impl MergeWith<PrivacyPart> for Privacy {
    fn merge_with(&mut self, part: &PrivacyPart) {
        merge!((self, part), disable_usage_history);
        merge_clone!((self, part), usage_history_days);
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Clipboard {
    pub disable_primary: bool,
    /// Flatpak app ids that get the data-control protocols, which sandboxed apps don't get
    /// otherwise. Password managers need them to copy while another window has focus.
    pub allow_control: Vec<String>,
}

#[derive(knuffel::Decode, Debug, Default, Clone, PartialEq, Eq)]
pub struct ClipboardPart {
    #[knuffel(child)]
    pub disable_primary: Option<Flag>,
    #[knuffel(children(name = "allow-control"), unwrap(argument))]
    pub allow_control: Vec<String>,
}

impl MergeWith<ClipboardPart> for Clipboard {
    fn merge_with(&mut self, part: &ClipboardPart) {
        merge!((self, part), disable_primary);

        self.allow_control
            .extend(part.allow_control.iter().cloned());
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Overview {
    pub zoom: f64,
    pub backdrop_color: Color,
    pub workspace_shadow: WorkspaceShadow,
}

impl Default for Overview {
    fn default() -> Self {
        Self {
            zoom: 0.5,
            backdrop_color: DEFAULT_BACKDROP_COLOR,
            workspace_shadow: WorkspaceShadow::default(),
        }
    }
}

#[derive(knuffel::Decode, Debug, Clone, Copy, PartialEq)]
pub struct OverviewPart {
    #[knuffel(child, unwrap(argument))]
    pub zoom: Option<FloatOrInt<0, 1>>,
    #[knuffel(child)]
    pub backdrop_color: Option<Color>,
    #[knuffel(child)]
    pub workspace_shadow: Option<WorkspaceShadowPart>,
}

impl MergeWith<OverviewPart> for Overview {
    fn merge_with(&mut self, part: &OverviewPart) {
        merge!((self, part), zoom, workspace_shadow);
        merge_clone!((self, part), backdrop_color);
    }
}

#[derive(knuffel::Decode, Debug, Default, Clone, PartialEq, Eq)]
pub struct Environment(#[knuffel(children)] pub Vec<EnvironmentVariable>);

#[derive(knuffel::Decode, Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentVariable {
    #[knuffel(node_name)]
    pub name: String,
    #[knuffel(argument)]
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XwaylandSatellite {
    pub off: bool,
    pub path: String,
}

impl Default for XwaylandSatellite {
    fn default() -> Self {
        Self {
            off: false,
            path: String::from("xwayland-satellite"),
        }
    }
}

#[derive(knuffel::Decode, Debug, Clone, PartialEq, Eq)]
pub struct XwaylandSatellitePart {
    #[knuffel(child)]
    pub off: bool,
    #[knuffel(child)]
    pub on: bool,
    #[knuffel(child, unwrap(argument))]
    pub path: Option<String>,
}

impl MergeWith<XwaylandSatellitePart> for XwaylandSatellite {
    fn merge_with(&mut self, part: &XwaylandSatellitePart) {
        self.off |= part.off;
        if part.on {
            self.off = false;
        }

        merge_clone!((self, part), path);
    }
}
