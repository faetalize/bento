use std::str::FromStr;
use std::time::Duration;

use bitflags::bitflags;
use knuffel::errors::DecodeError;
use miette::miette;
use niri_ipc::{LayoutSwitchTarget, PositionChange, SizeChange, WorkspaceReferenceArg};
use smithay::input::keyboard::keysyms::KEY_NoSymbol;
use smithay::input::keyboard::xkb::{keysym_from_name, KEYSYM_CASE_INSENSITIVE, KEYSYM_NO_FLAGS};
use smithay::input::keyboard::Keysym;
use tracing::warn;

use crate::input::ModKey;
use crate::tiling::{EngineFile, ShellFile, TilingOption};
use crate::utils::{expect_only_children, MergeWith};

#[derive(Debug, Default, PartialEq)]
pub struct Binds(pub Vec<Bind>);

#[derive(Debug, Clone, PartialEq)]
pub struct Bind {
    pub key: Key,
    pub action: BoundAction,
    pub repeat: bool,
    pub pass_through: Option<bool>,
    pub cooldown: Option<Duration>,
    pub allow_when_locked: bool,
    pub allow_inhibiting: bool,
    pub hotkey_overlay_title: Option<Option<String>>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BoundAction {
    Press(Action),
    Release(Action),
    Both { press: Action, release: Action },
}

impl Bind {
    pub fn has_press(&self) -> bool {
        matches!(
            self.action,
            BoundAction::Press(_) | BoundAction::Both { .. }
        )
    }

    pub fn has_release(&self) -> bool {
        matches!(
            self.action,
            BoundAction::Release(_) | BoundAction::Both { .. }
        )
    }

    pub fn press_action(&self) -> Option<&Action> {
        match &self.action {
            BoundAction::Press(action) => Some(action),
            BoundAction::Both { press, .. } => Some(press),
            BoundAction::Release(_) => None,
        }
    }

    pub fn release_action(&self) -> Option<&Action> {
        match &self.action {
            BoundAction::Release(action) => Some(action),
            BoundAction::Both { release, .. } => Some(release),
            BoundAction::Press(_) => None,
        }
    }

    pub fn into_action(self, pressed: bool) -> Option<Action> {
        match (self.action, pressed) {
            (BoundAction::Press(action), true) | (BoundAction::Release(action), false) => {
                Some(action)
            }
            (BoundAction::Both { press, .. }, true) => Some(press),
            (BoundAction::Both { release, .. }, false) => Some(release),
            _ => None,
        }
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy, Hash)]
pub struct Key {
    pub trigger: Trigger,
    pub modifiers: Modifiers,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy, Hash)]
pub enum Trigger {
    Keysym(Keysym),
    CompositorMod,
    Modifier(ModKey),
    MouseLeft,
    MouseRight,
    MouseMiddle,
    MouseBack,
    MouseForward,
    WheelScrollDown,
    WheelScrollUp,
    WheelScrollLeft,
    WheelScrollRight,
    TouchpadScrollDown,
    TouchpadScrollUp,
    TouchpadScrollLeft,
    TouchpadScrollRight,
    TabletStylusButton1,
    TabletStylusButton2,
    TabletStylusButton3,
}

/// Returns whether `keysym` is a modifier key like `Shift_L`.
///
/// This function matches what the niri config considers modifiers.
/// So, it does not correspond exactly to `keysym.is_modifier_key()`.
/// For example, unlike XKB, `Caps_Lock` and `ISO_Next_Group` aren't considered modifiers.
pub fn is_keysym_modifier(keysym: Keysym) -> bool {
    ModKey::from_keysym(keysym).is_some()
}

impl Trigger {
    pub fn is_modifier(self) -> bool {
        match self {
            Self::CompositorMod | Self::Modifier(_) => true,
            Self::Keysym(keysym) => is_keysym_modifier(keysym),
            _ => false,
        }
    }

    pub fn is_generic_modifier(self) -> bool {
        matches!(self, Self::CompositorMod | Self::Modifier(_))
    }

    /// The modifier flags that this trigger sets, if it is a modifier key.
    pub fn implied_modifier(self) -> Modifiers {
        match self {
            Self::CompositorMod => Modifiers::COMPOSITOR,
            Self::Modifier(modifier) => modifier.to_modifiers(),
            Self::Keysym(keysym) => ModKey::from_keysym(keysym)
                .map_or(Modifiers::empty(), |modifier| modifier.to_modifiers()),
            _ => Modifiers::empty(),
        }
    }

    pub fn is_keyboard(self) -> bool {
        matches!(
            self,
            Trigger::Keysym(_) | Trigger::CompositorMod | Trigger::Modifier(_)
        )
    }

    pub fn is_scroll(self) -> bool {
        matches!(
            self,
            Trigger::WheelScrollDown
                | Trigger::WheelScrollUp
                | Trigger::WheelScrollLeft
                | Trigger::WheelScrollRight
                | Trigger::TouchpadScrollDown
                | Trigger::TouchpadScrollUp
                | Trigger::TouchpadScrollLeft
                | Trigger::TouchpadScrollRight
        )
    }
}

impl Key {
    /// Whether the two keys are triggered by the same key press.
    ///
    /// Two different keybinds can be triggered by the same key press. For example, a modifier key
    /// can be spelled as the modifier itself (`Alt`) or as its keysym (`Alt_L`).
    pub fn conflicts_with(&self, other: &Self) -> bool {
        // The trigger and the modifiers match exactly.
        //
        // All non-modifier triggers fall into this category.
        if *self == *other {
            return true;
        }

        // Modifiers include the trigger's implied modifier, so differing modifiers can never be
        // triggered by the same key press.
        if self.modifiers != other.modifiers {
            return false;
        }

        // Generic-modifier-only binds are press-order-independent, so only their modifier set
        // (which already includes the trigger implied modifier) has to match.
        (self.trigger.is_generic_modifier() && other.trigger.is_modifier())
            || (self.trigger.is_modifier() && other.trigger.is_generic_modifier())
    }
}

bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub struct Modifiers : u8 {
        const CTRL = 1;
        const SHIFT = 1 << 1;
        const ALT = 1 << 2;
        const SUPER = 1 << 3;
        const ISO_LEVEL3_SHIFT = 1 << 4;
        const ISO_LEVEL5_SHIFT = 1 << 5;
        const COMPOSITOR = 1 << 6;
    }
}

#[derive(knuffel::Decode, Debug, Default, Clone, PartialEq)]
pub struct SwitchBinds {
    #[knuffel(child)]
    pub lid_open: Option<SwitchAction>,
    #[knuffel(child)]
    pub lid_close: Option<SwitchAction>,
    #[knuffel(child)]
    pub tablet_mode_on: Option<SwitchAction>,
    #[knuffel(child)]
    pub tablet_mode_off: Option<SwitchAction>,
}

impl MergeWith<SwitchBinds> for SwitchBinds {
    fn merge_with(&mut self, part: &SwitchBinds) {
        merge_clone_opt!(
            (self, part),
            lid_open,
            lid_close,
            tablet_mode_on,
            tablet_mode_off,
        );
    }
}

#[derive(knuffel::Decode, Debug, Clone, PartialEq)]
pub struct SwitchAction {
    #[knuffel(child, unwrap(arguments))]
    pub spawn: Vec<String>,
}

// Remember to add new actions to the CLI enum too.
#[derive(knuffel::Decode, Debug, Clone, PartialEq)]
pub enum Action {
    Quit(#[knuffel(property(name = "skip-confirmation"), default)] bool),
    Restart(#[knuffel(argument)] String),
    ChangeVt(#[knuffel(argument)] u8),
    Suspend,
    PowerOffMonitors,
    PowerOnMonitors,
    ToggleDebugTint,
    DebugToggleOpaqueRegions,
    DebugToggleDamage,
    ToggleTouchpad,
    BrightnessUp(#[knuffel(property(name = "step"))] Option<u8>),
    BrightnessDown(#[knuffel(property(name = "step"))] Option<u8>),
    KeyboardBacklightUp(#[knuffel(property(name = "step"))] Option<u8>),
    KeyboardBacklightDown(#[knuffel(property(name = "step"))] Option<u8>),
    ToggleKeyboardBacklight,
    VolumeUp(#[knuffel(property(name = "step"))] Option<u8>),
    VolumeDown(#[knuffel(property(name = "step"))] Option<u8>),
    ToggleMute,
    ToggleMicMute,
    MediaPlayPause,
    MediaNext,
    MediaPrevious,
    MediaStop,
    Spawn(#[knuffel(arguments)] Vec<String>),
    SpawnSh(#[knuffel(argument)] String),
    DoScreenTransition(#[knuffel(property(name = "delay-ms"))] Option<u16>),
    #[knuffel(skip)]
    ConfirmScreenshot {
        write_to_disk: bool,
    },
    #[knuffel(skip)]
    CancelScreenshot,
    #[knuffel(skip)]
    ScreenshotTogglePointer,
    Screenshot(
        #[knuffel(property(name = "show-pointer"), default = true)] bool,
        // Path; not settable from knuffel
        Option<String>,
    ),
    ScreenshotScreen(
        #[knuffel(property(name = "write-to-disk"), default = true)] bool,
        #[knuffel(property(name = "show-pointer"), default = true)] bool,
        // Path; not settable from knuffel
        Option<String>,
    ),
    ToggleScreenRecording,
    ScreenshotWindow(
        #[knuffel(property(name = "write-to-disk"), default = true)] bool,
        #[knuffel(property(name = "show-pointer"), default = false)] bool,
        // Path; not settable from knuffel
        Option<String>,
    ),
    #[knuffel(skip)]
    ScreenshotWindowById {
        id: u64,
        write_to_disk: bool,
        show_pointer: bool,
        path: Option<String>,
    },
    ToggleKeyboardShortcutsInhibit,
    CloseWindow,
    #[knuffel(skip)]
    CloseWindowById(u64),
    FullscreenWindow,
    #[knuffel(skip)]
    FullscreenWindowById(u64),
    ToggleWindowedFullscreen,
    #[knuffel(skip)]
    ToggleWindowedFullscreenById(u64),
    #[knuffel(skip)]
    FocusWindow(u64),
    FocusWindowPrevious,
    FocusWorkspaceDown,
    #[knuffel(skip)]
    FocusWorkspaceDownUnderMouse,
    FocusWorkspaceUp,
    #[knuffel(skip)]
    FocusWorkspaceUpUnderMouse,
    FocusWorkspace(#[knuffel(argument)] WorkspaceReference),
    FocusWorkspacePrevious,
    MoveWindowToWorkspaceDown(#[knuffel(property(name = "focus"), default = true)] bool),
    MoveWindowToWorkspaceUp(#[knuffel(property(name = "focus"), default = true)] bool),
    MoveWindowToWorkspace(
        #[knuffel(argument)] WorkspaceReference,
        #[knuffel(property(name = "focus"), default = true)] bool,
    ),
    #[knuffel(skip)]
    MoveWindowToWorkspaceById {
        window_id: u64,
        reference: WorkspaceReference,
        focus: bool,
    },
    MoveWorkspaceDown,
    MoveWorkspaceUp,
    MoveWorkspaceToIndex(#[knuffel(argument)] usize),
    #[knuffel(skip)]
    MoveWorkspaceToIndexByRef {
        new_idx: usize,
        reference: WorkspaceReference,
    },
    #[knuffel(skip)]
    MoveWorkspaceToMonitorByRef {
        output_name: String,
        reference: WorkspaceReference,
    },
    MoveWorkspaceToMonitor(#[knuffel(argument)] String),
    SetWorkspaceName(#[knuffel(argument)] String),
    #[knuffel(skip)]
    SetWorkspaceNameByRef {
        name: String,
        reference: WorkspaceReference,
    },
    UnsetWorkspaceName,
    #[knuffel(skip)]
    UnsetWorkSpaceNameByRef(#[knuffel(argument)] WorkspaceReference),
    FocusMonitorLeft,
    FocusMonitorRight,
    FocusMonitorDown,
    FocusMonitorUp,
    FocusMonitorPrevious,
    FocusMonitorNext,
    FocusMonitor(#[knuffel(argument)] String),
    MoveWindowToMonitorLeft,
    MoveWindowToMonitorRight,
    MoveWindowToMonitorDown,
    MoveWindowToMonitorUp,
    MoveWindowToMonitorPrevious,
    MoveWindowToMonitorNext,
    MoveWindowToMonitor(#[knuffel(argument)] String),
    #[knuffel(skip)]
    MoveWindowToMonitorById {
        id: u64,
        output: String,
    },
    MaximizeWindowToEdges,
    #[knuffel(skip)]
    MaximizeWindowToEdgesById(u64),
    LayoutAction(
        #[knuffel(argument)] String,
        #[knuffel(arguments)] Vec<TilingOption>,
        // The window to run it for, if not the focused one; not settable from knuffel.
        Option<u64>,
    ),
    SwitchLayout(#[knuffel(argument, str)] LayoutSwitchTarget),
    ShowHotkeyOverlay,
    ReloadShell,
    /// One of the shell's own actions, by the name its module gives it, with its arguments.
    ShellAction(
        #[knuffel(argument)] String,
        #[knuffel(arguments)] Vec<String>,
    ),
    MoveWorkspaceToMonitorLeft,
    MoveWorkspaceToMonitorRight,
    MoveWorkspaceToMonitorDown,
    MoveWorkspaceToMonitorUp,
    MoveWorkspaceToMonitorPrevious,
    MoveWorkspaceToMonitorNext,
    ToggleWindowFloating,
    #[knuffel(skip)]
    ToggleWindowFloatingById(u64),
    MoveWindowToFloating,
    #[knuffel(skip)]
    MoveWindowToFloatingById(u64),
    MoveWindowToTiling,
    #[knuffel(skip)]
    MoveWindowToTilingById(u64),
    FocusFloating,
    FocusTiling,
    SwitchFocusBetweenFloatingAndTiling,
    #[knuffel(skip)]
    MoveFloatingWindowById {
        id: Option<u64>,
        x: PositionChange,
        y: PositionChange,
    },
    FocusFloatingLeft,
    FocusFloatingRight,
    FocusFloatingUp,
    FocusFloatingDown,
    MoveFloatingLeft,
    MoveFloatingRight,
    MoveFloatingUp,
    MoveFloatingDown,
    FocusFloatingLeftmost,
    FocusFloatingRightmost,
    FocusFloatingTopmost,
    FocusFloatingBottommost,
    CenterFloatingWindow,
    SetFloatingWindowWidth(#[knuffel(argument, str)] SizeChange),
    SetFloatingWindowHeight(#[knuffel(argument, str)] SizeChange),
    GroupWindowLeft,
    GroupWindowRight,
    GroupWindowUp,
    GroupWindowDown,
    UngroupWindow,
    ToggleWindowRuleOpacity,
    #[knuffel(skip)]
    ToggleWindowRuleOpacityById(u64),
    SetDynamicCastWindow,
    #[knuffel(skip)]
    SetDynamicCastWindowById(u64),
    SetDynamicCastMonitor(#[knuffel(argument)] Option<String>),
    ClearDynamicCastTarget,
    #[knuffel(skip)]
    StopCast(u64),
    ToggleOverview,
    OpenOverview,
    CloseOverview,
    #[knuffel(skip)]
    ToggleWindowUrgent(u64),
    #[knuffel(skip)]
    SetWindowUrgent(u64),
    #[knuffel(skip)]
    UnsetWindowUrgent(u64),
    #[knuffel(skip)]
    LoadConfigFile(#[knuffel(argument)] Option<String>),

    // Doesn't look like knuffel allows gating on #[cfg(test)]...
    #[knuffel(skip)]
    TestAction,
}

impl Action {
    /// Whether it's what a laptop's or a keyboard's keys for the volume, the brightness and what
    /// plays do: fine on the lock screen and over the screenshot screen.
    pub fn is_media_key(&self) -> bool {
        matches!(
            self,
            Action::BrightnessUp(_)
                | Action::BrightnessDown(_)
                | Action::KeyboardBacklightUp(_)
                | Action::KeyboardBacklightDown(_)
                | Action::ToggleKeyboardBacklight
                | Action::VolumeUp(_)
                | Action::VolumeDown(_)
                | Action::ToggleMute
                | Action::ToggleMicMute
                | Action::MediaPlayPause
                | Action::MediaNext
                | Action::MediaPrevious
                | Action::MediaStop
        )
    }
}

impl From<niri_ipc::Action> for Action {
    fn from(value: niri_ipc::Action) -> Self {
        match value {
            niri_ipc::Action::Quit { skip_confirmation } => Self::Quit(skip_confirmation),
            niri_ipc::Action::ChangeVt { vt } => Self::ChangeVt(vt),
            niri_ipc::Action::PowerOffMonitors {} => Self::PowerOffMonitors,
            niri_ipc::Action::PowerOnMonitors {} => Self::PowerOnMonitors,
            niri_ipc::Action::Spawn { command } => Self::Spawn(command),
            niri_ipc::Action::SpawnSh { command } => Self::SpawnSh(command),
            niri_ipc::Action::DoScreenTransition { delay_ms } => Self::DoScreenTransition(delay_ms),
            niri_ipc::Action::Screenshot { show_pointer, path } => {
                Self::Screenshot(show_pointer, path)
            }
            niri_ipc::Action::ToggleScreenRecording {} => Self::ToggleScreenRecording,
            niri_ipc::Action::ScreenshotScreen {
                write_to_disk,
                show_pointer,
                path,
            } => Self::ScreenshotScreen(write_to_disk, show_pointer, path),
            niri_ipc::Action::ScreenshotWindow {
                id: None,
                write_to_disk,
                show_pointer,
                path,
            } => Self::ScreenshotWindow(write_to_disk, show_pointer, path),
            niri_ipc::Action::ScreenshotWindow {
                id: Some(id),
                write_to_disk,
                show_pointer,
                path,
            } => Self::ScreenshotWindowById {
                id,
                write_to_disk,
                show_pointer,
                path,
            },
            niri_ipc::Action::ToggleKeyboardShortcutsInhibit {} => {
                Self::ToggleKeyboardShortcutsInhibit
            }
            niri_ipc::Action::CloseWindow { id: None } => Self::CloseWindow,
            niri_ipc::Action::CloseWindow { id: Some(id) } => Self::CloseWindowById(id),
            niri_ipc::Action::FullscreenWindow { id: None } => Self::FullscreenWindow,
            niri_ipc::Action::FullscreenWindow { id: Some(id) } => Self::FullscreenWindowById(id),
            niri_ipc::Action::ToggleWindowedFullscreen { id: None } => {
                Self::ToggleWindowedFullscreen
            }
            niri_ipc::Action::ToggleWindowedFullscreen { id: Some(id) } => {
                Self::ToggleWindowedFullscreenById(id)
            }
            niri_ipc::Action::FocusWindow { id } => Self::FocusWindow(id),
            niri_ipc::Action::FocusWindowPrevious {} => Self::FocusWindowPrevious,
            niri_ipc::Action::FocusWorkspaceDown {} => Self::FocusWorkspaceDown,
            niri_ipc::Action::FocusWorkspaceUp {} => Self::FocusWorkspaceUp,
            niri_ipc::Action::FocusWorkspace { reference } => {
                Self::FocusWorkspace(WorkspaceReference::from(reference))
            }
            niri_ipc::Action::FocusWorkspacePrevious {} => Self::FocusWorkspacePrevious,
            niri_ipc::Action::MoveWindowToWorkspaceDown { focus } => {
                Self::MoveWindowToWorkspaceDown(focus)
            }
            niri_ipc::Action::MoveWindowToWorkspaceUp { focus } => {
                Self::MoveWindowToWorkspaceUp(focus)
            }
            niri_ipc::Action::MoveWindowToWorkspace {
                window_id: None,
                reference,
                focus,
            } => Self::MoveWindowToWorkspace(WorkspaceReference::from(reference), focus),
            niri_ipc::Action::MoveWindowToWorkspace {
                window_id: Some(window_id),
                reference,
                focus,
            } => Self::MoveWindowToWorkspaceById {
                window_id,
                reference: WorkspaceReference::from(reference),
                focus,
            },
            niri_ipc::Action::MoveWorkspaceDown {} => Self::MoveWorkspaceDown,
            niri_ipc::Action::MoveWorkspaceUp {} => Self::MoveWorkspaceUp,
            niri_ipc::Action::SetWorkspaceName {
                name,
                workspace: None,
            } => Self::SetWorkspaceName(name),
            niri_ipc::Action::SetWorkspaceName {
                name,
                workspace: Some(reference),
            } => Self::SetWorkspaceNameByRef {
                name,
                reference: WorkspaceReference::from(reference),
            },
            niri_ipc::Action::UnsetWorkspaceName { reference: None } => Self::UnsetWorkspaceName,
            niri_ipc::Action::UnsetWorkspaceName {
                reference: Some(reference),
            } => Self::UnsetWorkSpaceNameByRef(WorkspaceReference::from(reference)),
            niri_ipc::Action::FocusMonitorLeft {} => Self::FocusMonitorLeft,
            niri_ipc::Action::FocusMonitorRight {} => Self::FocusMonitorRight,
            niri_ipc::Action::FocusMonitorDown {} => Self::FocusMonitorDown,
            niri_ipc::Action::FocusMonitorUp {} => Self::FocusMonitorUp,
            niri_ipc::Action::FocusMonitorPrevious {} => Self::FocusMonitorPrevious,
            niri_ipc::Action::FocusMonitorNext {} => Self::FocusMonitorNext,
            niri_ipc::Action::FocusMonitor { output } => Self::FocusMonitor(output),
            niri_ipc::Action::MoveWindowToMonitorLeft {} => Self::MoveWindowToMonitorLeft,
            niri_ipc::Action::MoveWindowToMonitorRight {} => Self::MoveWindowToMonitorRight,
            niri_ipc::Action::MoveWindowToMonitorDown {} => Self::MoveWindowToMonitorDown,
            niri_ipc::Action::MoveWindowToMonitorUp {} => Self::MoveWindowToMonitorUp,
            niri_ipc::Action::MoveWindowToMonitorPrevious {} => Self::MoveWindowToMonitorPrevious,
            niri_ipc::Action::MoveWindowToMonitorNext {} => Self::MoveWindowToMonitorNext,
            niri_ipc::Action::MoveWindowToMonitor { id: None, output } => {
                Self::MoveWindowToMonitor(output)
            }
            niri_ipc::Action::MoveWindowToMonitor {
                id: Some(id),
                output,
            } => Self::MoveWindowToMonitorById { id, output },
            niri_ipc::Action::MaximizeWindowToEdges { id: None } => Self::MaximizeWindowToEdges,
            niri_ipc::Action::MaximizeWindowToEdges { id: Some(id) } => {
                Self::MaximizeWindowToEdgesById(id)
            }
            niri_ipc::Action::LayoutAction { name, args } => Self::LayoutAction(
                name,
                args.into_iter().map(TilingOption::from_arg).collect(),
                None,
            ),
            niri_ipc::Action::SwitchLayout { layout } => Self::SwitchLayout(layout),
            niri_ipc::Action::ShowHotkeyOverlay {} => Self::ShowHotkeyOverlay,
            niri_ipc::Action::ReloadShell {} => Self::ReloadShell,
            niri_ipc::Action::ShellAction { name, args } => Self::ShellAction(name, args),
            niri_ipc::Action::MoveWorkspaceToMonitorLeft {} => Self::MoveWorkspaceToMonitorLeft,
            niri_ipc::Action::MoveWorkspaceToMonitorRight {} => Self::MoveWorkspaceToMonitorRight,
            niri_ipc::Action::MoveWorkspaceToMonitorDown {} => Self::MoveWorkspaceToMonitorDown,
            niri_ipc::Action::MoveWorkspaceToMonitorUp {} => Self::MoveWorkspaceToMonitorUp,
            niri_ipc::Action::MoveWorkspaceToMonitorPrevious {} => {
                Self::MoveWorkspaceToMonitorPrevious
            }
            niri_ipc::Action::MoveWorkspaceToIndex {
                index,
                reference: Some(reference),
            } => Self::MoveWorkspaceToIndexByRef {
                new_idx: index,
                reference: WorkspaceReference::from(reference),
            },
            niri_ipc::Action::MoveWorkspaceToIndex {
                index,
                reference: None,
            } => Self::MoveWorkspaceToIndex(index),
            niri_ipc::Action::MoveWorkspaceToMonitor {
                output,
                reference: Some(reference),
            } => Self::MoveWorkspaceToMonitorByRef {
                output_name: output,
                reference: WorkspaceReference::from(reference),
            },
            niri_ipc::Action::MoveWorkspaceToMonitor {
                output,
                reference: None,
            } => Self::MoveWorkspaceToMonitor(output),
            niri_ipc::Action::MoveWorkspaceToMonitorNext {} => Self::MoveWorkspaceToMonitorNext,
            niri_ipc::Action::ToggleDebugTint {} => Self::ToggleDebugTint,
            niri_ipc::Action::DebugToggleOpaqueRegions {} => Self::DebugToggleOpaqueRegions,
            niri_ipc::Action::DebugToggleDamage {} => Self::DebugToggleDamage,
            niri_ipc::Action::ToggleTouchpad {} => Self::ToggleTouchpad,
            niri_ipc::Action::BrightnessUp { step } => Self::BrightnessUp(step),
            niri_ipc::Action::BrightnessDown { step } => Self::BrightnessDown(step),
            niri_ipc::Action::KeyboardBacklightUp { step } => Self::KeyboardBacklightUp(step),
            niri_ipc::Action::KeyboardBacklightDown { step } => Self::KeyboardBacklightDown(step),
            niri_ipc::Action::ToggleKeyboardBacklight {} => Self::ToggleKeyboardBacklight,
            niri_ipc::Action::VolumeUp { step } => Self::VolumeUp(step),
            niri_ipc::Action::VolumeDown { step } => Self::VolumeDown(step),
            niri_ipc::Action::ToggleMute {} => Self::ToggleMute,
            niri_ipc::Action::ToggleMicMute {} => Self::ToggleMicMute,
            niri_ipc::Action::MediaPlayPause {} => Self::MediaPlayPause,
            niri_ipc::Action::MediaNext {} => Self::MediaNext,
            niri_ipc::Action::MediaPrevious {} => Self::MediaPrevious,
            niri_ipc::Action::MediaStop {} => Self::MediaStop,
            niri_ipc::Action::ToggleWindowFloating { id: None } => Self::ToggleWindowFloating,
            niri_ipc::Action::ToggleWindowFloating { id: Some(id) } => {
                Self::ToggleWindowFloatingById(id)
            }
            niri_ipc::Action::MoveWindowToFloating { id: None } => Self::MoveWindowToFloating,
            niri_ipc::Action::MoveWindowToFloating { id: Some(id) } => {
                Self::MoveWindowToFloatingById(id)
            }
            niri_ipc::Action::MoveWindowToTiling { id: None } => Self::MoveWindowToTiling,
            niri_ipc::Action::MoveWindowToTiling { id: Some(id) } => {
                Self::MoveWindowToTilingById(id)
            }
            niri_ipc::Action::FocusFloating {} => Self::FocusFloating,
            niri_ipc::Action::FocusTiling {} => Self::FocusTiling,
            niri_ipc::Action::SwitchFocusBetweenFloatingAndTiling {} => {
                Self::SwitchFocusBetweenFloatingAndTiling
            }
            niri_ipc::Action::MoveFloatingWindow { id, x, y } => {
                Self::MoveFloatingWindowById { id, x, y }
            }
            niri_ipc::Action::FocusFloatingLeft {} => Self::FocusFloatingLeft,
            niri_ipc::Action::FocusFloatingRight {} => Self::FocusFloatingRight,
            niri_ipc::Action::FocusFloatingUp {} => Self::FocusFloatingUp,
            niri_ipc::Action::FocusFloatingDown {} => Self::FocusFloatingDown,
            niri_ipc::Action::MoveFloatingLeft {} => Self::MoveFloatingLeft,
            niri_ipc::Action::MoveFloatingRight {} => Self::MoveFloatingRight,
            niri_ipc::Action::MoveFloatingUp {} => Self::MoveFloatingUp,
            niri_ipc::Action::MoveFloatingDown {} => Self::MoveFloatingDown,
            niri_ipc::Action::FocusFloatingLeftmost {} => Self::FocusFloatingLeftmost,
            niri_ipc::Action::FocusFloatingRightmost {} => Self::FocusFloatingRightmost,
            niri_ipc::Action::FocusFloatingTopmost {} => Self::FocusFloatingTopmost,
            niri_ipc::Action::FocusFloatingBottommost {} => Self::FocusFloatingBottommost,
            niri_ipc::Action::CenterFloatingWindow {} => Self::CenterFloatingWindow,
            niri_ipc::Action::SetFloatingWindowWidth { change } => {
                Self::SetFloatingWindowWidth(change)
            }
            niri_ipc::Action::SetFloatingWindowHeight { change } => {
                Self::SetFloatingWindowHeight(change)
            }
            niri_ipc::Action::GroupWindowLeft {} => Self::GroupWindowLeft,
            niri_ipc::Action::GroupWindowRight {} => Self::GroupWindowRight,
            niri_ipc::Action::GroupWindowUp {} => Self::GroupWindowUp,
            niri_ipc::Action::GroupWindowDown {} => Self::GroupWindowDown,
            niri_ipc::Action::UngroupWindow {} => Self::UngroupWindow,
            niri_ipc::Action::ToggleWindowRuleOpacity { id: None } => Self::ToggleWindowRuleOpacity,
            niri_ipc::Action::ToggleWindowRuleOpacity { id: Some(id) } => {
                Self::ToggleWindowRuleOpacityById(id)
            }
            niri_ipc::Action::SetDynamicCastWindow { id: None } => Self::SetDynamicCastWindow,
            niri_ipc::Action::SetDynamicCastWindow { id: Some(id) } => {
                Self::SetDynamicCastWindowById(id)
            }
            niri_ipc::Action::SetDynamicCastMonitor { output } => {
                Self::SetDynamicCastMonitor(output)
            }
            niri_ipc::Action::ClearDynamicCastTarget {} => Self::ClearDynamicCastTarget,
            niri_ipc::Action::StopCast { session_id } => Self::StopCast(session_id),
            niri_ipc::Action::ToggleOverview {} => Self::ToggleOverview,
            niri_ipc::Action::OpenOverview {} => Self::OpenOverview,
            niri_ipc::Action::CloseOverview {} => Self::CloseOverview,
            niri_ipc::Action::ToggleWindowUrgent { id } => Self::ToggleWindowUrgent(id),
            niri_ipc::Action::SetWindowUrgent { id } => Self::SetWindowUrgent(id),
            niri_ipc::Action::UnsetWindowUrgent { id } => Self::UnsetWindowUrgent(id),
            niri_ipc::Action::LoadConfigFile { path } => Self::LoadConfigFile(path),
        }
    }
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub enum WorkspaceReference {
    Id(u64),
    Index(u8),
    Name(String),
}

impl From<WorkspaceReferenceArg> for WorkspaceReference {
    fn from(reference: WorkspaceReferenceArg) -> WorkspaceReference {
        match reference {
            WorkspaceReferenceArg::Id(id) => Self::Id(id),
            WorkspaceReferenceArg::Index(i) => Self::Index(i),
            WorkspaceReferenceArg::Name(n) => Self::Name(n),
        }
    }
}

impl<S: knuffel::traits::ErrorSpan> knuffel::DecodeScalar<S> for WorkspaceReference {
    fn type_check(
        type_name: &Option<knuffel::span::Spanned<knuffel::ast::TypeName, S>>,
        ctx: &mut knuffel::decode::Context<S>,
    ) {
        if let Some(type_name) = &type_name {
            ctx.emit_error(DecodeError::unexpected(
                type_name,
                "type name",
                "no type name expected for this node",
            ));
        }
    }

    fn raw_decode(
        val: &knuffel::span::Spanned<knuffel::ast::Literal, S>,
        ctx: &mut knuffel::decode::Context<S>,
    ) -> Result<WorkspaceReference, DecodeError<S>> {
        match &**val {
            knuffel::ast::Literal::String(ref s) => Ok(WorkspaceReference::Name(s.clone().into())),
            knuffel::ast::Literal::Int(ref value) => match value.try_into() {
                Ok(v) => Ok(WorkspaceReference::Index(v)),
                Err(e) => {
                    ctx.emit_error(DecodeError::conversion(val, e));
                    Ok(WorkspaceReference::Index(0))
                }
            },
            _ => {
                ctx.emit_error(DecodeError::unsupported(
                    val,
                    "Unsupported value, only numbers and strings are recognized",
                ));
                Ok(WorkspaceReference::Index(0))
            }
        }
    }
}

impl<S> knuffel::Decode<S> for Binds
where
    S: knuffel::traits::ErrorSpan,
{
    fn decode_node(
        node: &knuffel::ast::SpannedNode<S>,
        ctx: &mut knuffel::decode::Context<S>,
    ) -> Result<Self, DecodeError<S>> {
        expect_only_children(node, ctx);

        let mut nodes: Vec<&knuffel::ast::SpannedNode<S>> = Vec::new();
        let mut binds: Vec<Bind> = Vec::new();

        // `unbind` turns a shortcut off; `decode_unbinds` reads those.
        for child in node.children().filter(|c| &**c.node_name != UNBIND) {
            match Bind::decode_node(child, ctx) {
                Err(e) => {
                    ctx.emit_error(e);
                }
                Ok(bind) => {
                    let conflict = binds
                        .iter()
                        .position(|prev| prev.key.conflicts_with(&bind.key));
                    if let Some(idx) = conflict {
                        // Even though it's technically incorrect, we use
                        // `DecodeError::Missing` here because it labels the bind with
                        // "node starts here", which is the least bad option
                        ctx.emit_error(DecodeError::missing(
                            nodes[idx],
                            "keybind first defined here",
                        ));

                        ctx.emit_error(DecodeError::unexpected(
                            &child.node_name,
                            "keybind",
                            if binds[idx].key == bind.key {
                                "duplicate keybind later defined here"
                            } else {
                                "conflicting keybind later defined here"
                            },
                        ));
                    } else {
                        nodes.push(child);
                        binds.push(bind);
                    }
                }
            }
        }

        Ok(Self(binds))
    }
}

impl<S> knuffel::Decode<S> for Bind
where
    S: knuffel::traits::ErrorSpan,
{
    fn decode_node(
        node: &knuffel::ast::SpannedNode<S>,
        ctx: &mut knuffel::decode::Context<S>,
    ) -> Result<Self, DecodeError<S>> {
        if let Some(type_name) = &node.type_name {
            ctx.emit_error(DecodeError::unexpected(
                type_name,
                "type name",
                "no type name expected for this node",
            ));
        }

        for val in node.arguments.iter() {
            ctx.emit_error(DecodeError::unexpected(
                &val.literal,
                "argument",
                "no arguments expected for this node",
            ));
        }

        let key = node
            .node_name
            .parse::<Key>()
            .map_err(|e| DecodeError::conversion(&node.node_name, e.wrap_err("invalid keybind")))?;

        let mut repeat = None;
        let mut repeat_node = None;
        let mut pass_through = None;
        let mut cooldown = None;
        let mut allow_when_locked = false;
        let mut allow_when_locked_node = None;
        let mut allow_inhibiting = true;
        let mut hotkey_overlay_title = None;

        for (name, val) in &node.properties {
            match &***name {
                "repeat" => {
                    repeat = Some(knuffel::traits::DecodeScalar::decode(val, ctx)?);
                    repeat_node = Some(name);
                }
                "pass-through" => {
                    pass_through = Some(knuffel::traits::DecodeScalar::decode(val, ctx)?);

                    // Supporting this for mouse binds would be a bit weird. Mouse binds trigger
                    // compositor gestures, so should pass-through also trigger the corresponding
                    // gesture, on top of the bind? If yes, then there are some conflicts, e.g. with
                    // toggle-overview and the Mod+LMB move grab or LMB press-to-close-overview.
                    //
                    // All in all, this needs design, and I'm not sure why you'd want pass-through
                    // mouse binds anyway, so, let's do keyboard only for now.
                    if !key.trigger.is_keyboard() {
                        ctx.emit_error(DecodeError::unexpected(
                            name,
                            "property",
                            "pass-through is only supported for keyboard binds",
                        ));
                    }
                }
                "cooldown-ms" => {
                    cooldown = Some(Duration::from_millis(
                        knuffel::traits::DecodeScalar::decode(val, ctx)?,
                    ));
                }
                "allow-when-locked" => {
                    allow_when_locked = knuffel::traits::DecodeScalar::decode(val, ctx)?;
                    allow_when_locked_node = Some(name);
                }
                "allow-inhibiting" => {
                    allow_inhibiting = knuffel::traits::DecodeScalar::decode(val, ctx)?;
                }
                "hotkey-overlay-title" => {
                    hotkey_overlay_title = Some(knuffel::traits::DecodeScalar::decode(val, ctx)?);
                }
                name_str => {
                    ctx.emit_error(DecodeError::unexpected(
                        name,
                        "property",
                        format!("unexpected property `{}`", name_str.escape_default()),
                    ));
                }
            }
        }

        // If the action is invalid but the key is fine, we still want to return something.
        // That way, the parent can handle the existence of duplicate keybinds,
        // even if their contents are not valid.
        let dummy = Self {
            key,
            action: BoundAction::Press(Action::Spawn(vec![])),
            repeat: true,
            pass_through: None,
            cooldown: None,
            allow_when_locked: false,
            allow_inhibiting: true,
            hotkey_overlay_title: None,
        };

        // direct_action is an action node that is not wrapped in a press or release section
        let mut direct_action: Option<Action> = None;
        let mut press_action: Option<Action> = None;
        let mut release_action: Option<Action> = None;

        let decode_action = decode_bound_action::<S>;

        for child in node.children() {
            let child_name = &*child.node_name;
            let child_name: &str = child_name.as_ref();

            if child_name == "press" || child_name == "release" {
                let is_press = child_name == "press";
                let slot = if is_press {
                    &mut press_action
                } else {
                    &mut release_action
                };

                if slot.is_some() {
                    ctx.emit_error(DecodeError::unexpected(
                        &child.node_name,
                        "section",
                        format!("duplicate `{child_name}` section"),
                    ));
                    continue;
                }

                if direct_action.is_some() {
                    ctx.emit_error(DecodeError::unexpected(
                        &child.node_name,
                        "section",
                        "cannot mix direct actions with press/release sections",
                    ));
                    continue;
                }

                // The action is the section's single child node.
                let mut children = child.children();
                let Some(action_child) = children.next() else {
                    ctx.emit_error(DecodeError::missing(
                        child,
                        format!("expected an action for this {child_name} section"),
                    ));
                    continue;
                };

                for unwanted_child in children {
                    ctx.emit_error(DecodeError::unexpected(
                        unwanted_child,
                        "node",
                        "only one action is allowed per keybind",
                    ));
                }

                *slot = decode_action(ctx, action_child);
            } else {
                if direct_action.is_some() {
                    ctx.emit_error(DecodeError::unexpected(
                        &child.node_name,
                        "node",
                        "only one action is allowed per keybind",
                    ));
                    continue;
                }

                if press_action.is_some() || release_action.is_some() {
                    ctx.emit_error(DecodeError::unexpected(
                        &child.node_name,
                        "node",
                        "cannot mix direct actions with press/release sections",
                    ));
                    continue;
                }

                direct_action = decode_action(ctx, child);
            }
        }

        let press_action = press_action.or(direct_action);

        if release_action.is_some() && key.trigger.is_scroll() {
            ctx.emit_error(DecodeError::unexpected(
                node,
                "bind",
                "release sections are not supported for scroll binds",
            ));
            release_action = None;
        }

        if let Some(node) = repeat_node {
            if repeat == Some(true) && press_action.is_none() && release_action.is_some() {
                ctx.emit_error(DecodeError::unexpected(
                    node,
                    "property",
                    "release-only binds cannot repeat",
                ));
            }
        }

        if let Some(node) = allow_when_locked_node {
            for action in press_action.iter().chain(release_action.iter()) {
                // Spawns, and the keys of a laptop or a keyboard for the brightness, the volume
                // and what plays, which bento's default binds allow on the lock screen.
                if !(matches!(action, Action::Spawn(_) | Action::SpawnSh(_))
                    || action.is_media_key())
                {
                    ctx.emit_error(DecodeError::unexpected(
                        node,
                        "property",
                        "allow-when-locked can only be set on spawn, volume, brightness and media binds",
                    ));
                }
            }
        }

        // The toggle-inhibit action must always be uninhibitable.
        // Otherwise, it would be impossible to trigger it.
        if matches!(press_action, Some(Action::ToggleKeyboardShortcutsInhibit))
            || matches!(release_action, Some(Action::ToggleKeyboardShortcutsInhibit))
        {
            allow_inhibiting = false;
        }

        let repeat = match repeat {
            Some(value) => value,
            None => release_action.is_none(),
        };

        let action = match (press_action, release_action) {
            (Some(press), Some(release)) => BoundAction::Both { press, release },
            (Some(press), None) => BoundAction::Press(press),
            (None, Some(release)) => BoundAction::Release(release),
            (None, None) => {
                // If a press or release section was present, an error about its missing or
                // invalid action was already emitted above.
                let has_section = node.children().any(|child| {
                    let name = child.node_name.as_ref();
                    name == "press" || name == "release"
                });
                if !has_section {
                    ctx.emit_error(DecodeError::missing(
                        node,
                        "expected an action for this keybind",
                    ));
                }
                return Ok(dummy);
            }
        };

        Ok(Self {
            key,
            action,
            repeat,
            pass_through,
            cooldown,
            allow_when_locked,
            allow_inhibiting,
            hotkey_overlay_title,
        })
    }
}

/// The action a bind or an `unbind` names, in the main config, in an engine's file, where a name
/// that isn't one of bento's actions is the engine's, or in the shell's file, where every action
/// is the shell's.
fn decode_bound_action<S: knuffel::traits::ErrorSpan>(
    ctx: &mut knuffel::decode::Context<S>,
    child: &knuffel::ast::SpannedNode<S>,
) -> Option<Action> {
    let engine_file = ctx.get::<EngineFile>().is_some();
    let shell_file = ctx.get::<ShellFile>().is_some();
    match <Action as knuffel::Decode<S>>::decode_node(child, ctx) {
        // In the shell's file, binds are the shell's actions', by name. bento's own are bound
        // in the main config.
        Ok(_) if shell_file => {
            ctx.emit_error(DecodeError::unexpected(
                &child.node_name,
                "action",
                "the shell's file binds the shell's actions, by name, like \
                 `toggle-start-menu;`; bento's own actions are bound in the main config",
            ));
            None
        }
        // `layout-action` is for the command line. In a config, the engine's actions are
        // bound by name in its own file, so the main config's binds work under every
        // engine.
        Ok(Action::LayoutAction(..)) => {
            ctx.emit_error(DecodeError::unexpected(
                &child.node_name,
                "action",
                if engine_file {
                    "write the engine's action by its name, like `split-h;`"
                } else {
                    "engine actions are bound by name in the engine's own file, like \
                         `engines/bento.kdl` next to this config"
                },
            ));
            None
        }
        Ok(action) => Some(action),
        // In the engine's file, a name that isn't one of bento's actions is the engine's.
        // Whether the engine has it is checked when the engine runs.
        Err(DecodeError::Conversion { span, .. })
            if engine_file && is_span(&span, child.node_name.span()) =>
        {
            engine_action(child, ctx)
        }
        // In the shell's file, every action is the shell's. Whether the shell has it is checked
        // when the shell runs.
        Err(DecodeError::Conversion { span, .. })
            if shell_file && is_span(&span, child.node_name.span()) =>
        {
            shell_action(child, ctx)
        }
        Err(e) => {
            ctx.emit_error(e);
            None
        }
    }
}

/// The shortcuts a `binds` section turns off with `unbind`, each named the way a bind writes its
/// action: `unbind { focus-workspace 1; }`.
pub fn decode_unbinds<S: knuffel::traits::ErrorSpan>(
    node: &knuffel::ast::SpannedNode<S>,
    ctx: &mut knuffel::decode::Context<S>,
) -> Vec<Action> {
    let mut actions = Vec::new();
    for child in node.children().filter(|c| &**c.node_name == UNBIND) {
        let mut inner = child.children();
        let Some(action) = inner.next() else {
            ctx.emit_error(DecodeError::missing(
                child,
                "expected the action to turn off, like `unbind { focus-workspace 1; }`",
            ));
            continue;
        };
        for extra in inner {
            ctx.emit_error(DecodeError::unexpected(
                extra,
                "node",
                "only one action is turned off per unbind",
            ));
        }
        actions.extend(decode_bound_action(ctx, action));
    }
    actions
}

/// The file a bind is written in, which says how it names its action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindFile {
    /// The main config: bento's actions, and `shell-action` for a shell outside bento.
    Main,
    /// An engine's file, where the engine's actions are written by bare name.
    Engine,
    /// The shell's file, where only the shell's actions are written, by bare name.
    Shell,
}

/// The action written as `text`, the way a bind in `file` writes it, like `spawn "foot"` or
/// `move-window-to-workspace 2 focus=false`. `None` if it isn't one.
pub fn parse_action(text: &str, file: BindFile) -> Option<Action> {
    struct One(Option<Action>);
    impl<S: knuffel::traits::ErrorSpan> knuffel::DecodeChildren<S> for One {
        fn decode_children(
            nodes: &[knuffel::ast::SpannedNode<S>],
            ctx: &mut knuffel::decode::Context<S>,
        ) -> Result<Self, DecodeError<S>> {
            match nodes {
                [node] => Ok(One(decode_bound_action(ctx, node))),
                _ => Ok(One(None)),
            }
        }
    }
    let parsed =
        knuffel::parse_with_context::<One, knuffel::span::Span, _>("action.kdl", text, |ctx| {
            match file {
                BindFile::Main => (),
                BindFile::Engine => ctx.set(EngineFile),
                BindFile::Shell => ctx.set(ShellFile),
            }
        });
    parsed.ok().and_then(|one| one.0)
}

/// The node that turns a shortcut off in a `binds` section.
pub const UNBIND: &str = "unbind";

fn is_span<S: knuffel::traits::ErrorSpan>(a: &S, b: &S) -> bool {
    let a: miette::SourceSpan = a.clone().into();
    let b: miette::SourceSpan = b.clone().into();
    a == b
}

/// Reads an engine action written by bare name, like `resize 2 "right"`.
/// A shell action written by its name, with its arguments written as text.
fn shell_action<S: knuffel::traits::ErrorSpan>(
    node: &knuffel::ast::SpannedNode<S>,
    ctx: &mut knuffel::decode::Context<S>,
) -> Option<Action> {
    for name in node.properties.keys() {
        ctx.emit_error(DecodeError::unexpected(
            name,
            "property",
            format!("unexpected property `{}`", name.escape_default()),
        ));
    }
    if let Some(child) = node.children().next() {
        ctx.emit_error(DecodeError::unexpected(
            child,
            "node",
            "shell actions take arguments, not children",
        ));
    }
    let mut args = Vec::new();
    for value in &node.arguments {
        match knuffel::traits::DecodeScalar::decode(value, ctx) {
            Ok(TilingOption::String(text)) => args.push(text),
            Ok(TilingOption::Number(n)) => args.push(n.to_string()),
            Ok(TilingOption::Bool(b)) => args.push(b.to_string()),
            Ok(
                TilingOption::Gradient(_)
                | TilingOption::Pin(_)
                | TilingOption::Group(_)
                | TilingOption::Record(_),
            ) => (),
            Err(err) => ctx.emit_error(err),
        }
    }
    Some(Action::ShellAction(String::from(&**node.node_name), args))
}

fn engine_action<S: knuffel::traits::ErrorSpan>(
    node: &knuffel::ast::SpannedNode<S>,
    ctx: &mut knuffel::decode::Context<S>,
) -> Option<Action> {
    for name in node.properties.keys() {
        ctx.emit_error(DecodeError::unexpected(
            name,
            "property",
            format!("unexpected property `{}`", name.escape_default()),
        ));
    }
    if let Some(child) = node.children().next() {
        ctx.emit_error(DecodeError::unexpected(
            child,
            "node",
            "engine actions take arguments, not children",
        ));
    }
    let mut args = Vec::new();
    for value in &node.arguments {
        match knuffel::traits::DecodeScalar::decode(value, ctx) {
            Ok(value) => args.push(value),
            Err(err) => ctx.emit_error(err),
        }
    }
    Some(Action::LayoutAction(
        String::from(&**node.node_name),
        args,
        None,
    ))
}

impl FromStr for Key {
    type Err = miette::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.contains('\0') {
            return Err(miette!("invalid key with a null byte: {s:?}"));
        }

        let mut written_modifiers: Vec<(Modifiers, &str)> = Vec::new();

        let mut split = s.split('+');
        let key = split.next_back().unwrap();

        for part in split {
            let part = part.trim();
            let modifier = if part.eq_ignore_ascii_case("mod") {
                Modifiers::COMPOSITOR
            } else if part.eq_ignore_ascii_case("ctrl") || part.eq_ignore_ascii_case("control") {
                Modifiers::CTRL
            } else if part.eq_ignore_ascii_case("shift") {
                Modifiers::SHIFT
            } else if part.eq_ignore_ascii_case("alt") {
                Modifiers::ALT
            } else if part.eq_ignore_ascii_case("super") || part.eq_ignore_ascii_case("win") {
                Modifiers::SUPER
            } else if part.eq_ignore_ascii_case("iso_level3_shift")
                || part.eq_ignore_ascii_case("mod5")
            {
                Modifiers::ISO_LEVEL3_SHIFT
            } else if part.eq_ignore_ascii_case("iso_level5_shift")
                || part.eq_ignore_ascii_case("mod3")
            {
                Modifiers::ISO_LEVEL5_SHIFT
            } else {
                return Err(miette!("invalid modifier: {part}"));
            };

            written_modifiers.push((modifier, part));
        }

        let trigger = if key.eq_ignore_ascii_case("MouseLeft") {
            Trigger::MouseLeft
        } else if key.eq_ignore_ascii_case("MouseRight") {
            Trigger::MouseRight
        } else if key.eq_ignore_ascii_case("MouseMiddle") {
            Trigger::MouseMiddle
        } else if key.eq_ignore_ascii_case("MouseBack") {
            Trigger::MouseBack
        } else if key.eq_ignore_ascii_case("MouseForward") {
            Trigger::MouseForward
        } else if key.eq_ignore_ascii_case("WheelScrollDown") {
            Trigger::WheelScrollDown
        } else if key.eq_ignore_ascii_case("WheelScrollUp") {
            Trigger::WheelScrollUp
        } else if key.eq_ignore_ascii_case("WheelScrollLeft") {
            Trigger::WheelScrollLeft
        } else if key.eq_ignore_ascii_case("WheelScrollRight") {
            Trigger::WheelScrollRight
        } else if key.eq_ignore_ascii_case("TouchpadScrollDown") {
            Trigger::TouchpadScrollDown
        } else if key.eq_ignore_ascii_case("TouchpadScrollUp") {
            Trigger::TouchpadScrollUp
        } else if key.eq_ignore_ascii_case("TouchpadScrollLeft") {
            Trigger::TouchpadScrollLeft
        } else if key.eq_ignore_ascii_case("TouchpadScrollRight") {
            Trigger::TouchpadScrollRight
        } else if key.eq_ignore_ascii_case("TabletStylusButton1") {
            Trigger::TabletStylusButton1
        } else if key.eq_ignore_ascii_case("TabletStylusButton2") {
            Trigger::TabletStylusButton2
        } else if key.eq_ignore_ascii_case("TabletStylusButton3") {
            Trigger::TabletStylusButton3
        } else if key.eq_ignore_ascii_case("Mod") {
            Trigger::CompositorMod
        } else if key.eq_ignore_ascii_case("Ctrl") || key.eq_ignore_ascii_case("Control") {
            Trigger::Modifier(ModKey::Ctrl)
        } else if key.eq_ignore_ascii_case("Shift") {
            Trigger::Modifier(ModKey::Shift)
        } else if key.eq_ignore_ascii_case("Alt") {
            Trigger::Modifier(ModKey::Alt)
        } else if key.eq_ignore_ascii_case("Super") || key.eq_ignore_ascii_case("Win") {
            Trigger::Modifier(ModKey::Super)
        } else if key.eq_ignore_ascii_case("ISO_Level3_Shift") || key.eq_ignore_ascii_case("Mod5") {
            Trigger::Modifier(ModKey::IsoLevel3Shift)
        } else if key.eq_ignore_ascii_case("ISO_Level5_Shift") || key.eq_ignore_ascii_case("Mod3") {
            Trigger::Modifier(ModKey::IsoLevel5Shift)
        } else {
            let mut keysym = keysym_from_name(key, KEYSYM_CASE_INSENSITIVE);
            // The keyboard event handling code can receive either
            // XF86ScreenSaver or XF86Screensaver, because there is no
            // case mapping defined between these keysyms. If we just
            // use the case-insensitive version of keysym_from_name it
            // is not possible to bind the uppercase version, because the
            // case-insensitive match prefers the lowercase version when
            // there is a choice.
            //
            // Therefore, when we match this key with the initial
            // case-insensitive match we try a further case-sensitive match
            // (so that either key can be bound). If that fails, we change
            // to the uppercase version because:
            //
            // - A comment in xkb_keysym_from_name (in libxkbcommon) tells us that the uppercase
            //   version is the "best" of the two. [0]
            // - The xkbcommon crate only has a constant for ScreenSaver. [1]
            //
            // [0]: https://github.com/xkbcommon/libxkbcommon/blob/45a118d5325b051343b4b174f60c1434196fa7d4/src/keysym.c#L276
            // [1]: https://docs.rs/xkbcommon/latest/xkbcommon/xkb/keysyms/index.html#:~:text=KEY%5FXF86ScreenSaver
            //
            // See https://github.com/niri-wm/niri/issues/1969
            if keysym == Keysym::XF86_Screensaver {
                keysym = keysym_from_name(key, KEYSYM_NO_FLAGS);
                if keysym.raw() == KEY_NoSymbol {
                    keysym = Keysym::XF86_ScreenSaver;
                }
            }
            if keysym.raw() == KEY_NoSymbol {
                return Err(miette!("invalid key: {key}"));
            }
            Trigger::Keysym(keysym)
        };

        let mut modifiers = trigger.implied_modifier();
        for (modifier, spelling) in written_modifiers {
            if modifiers.contains(modifier) {
                warn!("redundant modifier `{spelling}` in keybind `{s}`");
            }

            modifiers |= modifier;
        }

        Ok(Key { trigger, modifiers })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_action_is_parsed_as_a_bind_writes_it() {
        assert_eq!(
            parse_action("spawn \"foot\";", BindFile::Main),
            Some(Action::Spawn(vec![String::from("foot")]))
        );
        assert_eq!(
            parse_action("shell-action \"toggle-start-menu\";", BindFile::Main),
            Some(Action::ShellAction(
                String::from("toggle-start-menu"),
                Vec::new()
            ))
        );
        // An engine's action by bare name, only as in the engine's file.
        assert_eq!(
            parse_action("move-to-workspace 1;", BindFile::Engine),
            Some(Action::LayoutAction(
                String::from("move-to-workspace"),
                vec![crate::TilingOption::Number(1.)],
                None
            ))
        );
        assert_eq!(parse_action("move-to-workspace 1;", BindFile::Main), None);
        assert_eq!(parse_action("nonsense {", BindFile::Main), None);
    }

    #[test]
    fn parse_xf86_screensaver() {
        assert_eq!(
            "XF86ScreenSaver".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Keysym(Keysym::XF86_ScreenSaver),
                modifiers: Modifiers::empty(),
            },
        );
        assert_eq!(
            "XF86Screensaver".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Keysym(Keysym::XF86_Screensaver),
                modifiers: Modifiers::empty(),
            }
        );
        assert_eq!(
            "xf86screensaver".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Keysym(Keysym::XF86_ScreenSaver),
                modifiers: Modifiers::empty(),
            }
        );
    }

    #[test]
    fn parse_iso_level_shifts() {
        assert_eq!(
            "ISO_Level3_Shift+A".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Keysym(Keysym::a),
                modifiers: Modifiers::ISO_LEVEL3_SHIFT
            },
        );
        assert_eq!(
            "Mod5+A".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Keysym(Keysym::a),
                modifiers: Modifiers::ISO_LEVEL3_SHIFT
            },
        );

        assert_eq!(
            "ISO_Level5_Shift+A".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Keysym(Keysym::a),
                modifiers: Modifiers::ISO_LEVEL5_SHIFT
            },
        );
        assert_eq!(
            "Mod3+A".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Keysym(Keysym::a),
                modifiers: Modifiers::ISO_LEVEL5_SHIFT
            },
        );
    }

    #[test]
    fn parse_bare_modifier_spellings() {
        // Each modifier can be spelled with its canonical name or an alias. A bare modifier key
        // parses to `Trigger::Modifier`.
        for (text, modifier) in [
            ("Ctrl", ModKey::Ctrl),
            ("Control", ModKey::Ctrl),
            ("Shift", ModKey::Shift),
            ("Alt", ModKey::Alt),
            ("Super", ModKey::Super),
            ("Win", ModKey::Super),
            ("Mod5", ModKey::IsoLevel3Shift),
            ("ISO_Level3_Shift", ModKey::IsoLevel3Shift),
            ("Mod3", ModKey::IsoLevel5Shift),
            ("ISO_Level5_Shift", ModKey::IsoLevel5Shift),
        ] {
            assert_eq!(
                text.parse::<Key>().unwrap(),
                Key {
                    trigger: Trigger::Modifier(modifier),
                    modifiers: modifier.to_modifiers(),
                },
                "parsing `{text}`",
            );
        }
    }

    #[test]
    fn parse_mod_as_trigger() {
        // The mod key keeps its own trigger, which is resolved to a real modifier at runtime.
        assert_eq!(
            "Mod".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::CompositorMod,
                modifiers: Modifiers::COMPOSITOR,
            },
        );

        // It can also be used together with other held modifiers.
        assert_eq!(
            "Ctrl+Mod".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::CompositorMod,
                modifiers: Modifiers::CTRL | Modifiers::COMPOSITOR,
            },
        );

        // `Mod` also works as a held modifier of another trigger.
        assert_eq!(
            "Mod+Control_L".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Keysym(Keysym::Control_L),
                modifiers: Modifiers::COMPOSITOR | Modifiers::CTRL,
            },
        );
    }

    #[test]
    fn parse_multi_modifier_triggers() {
        // A modifier key as the trigger with another held modifier, either spelled as the modifier
        // itself or as its keysym.
        assert_eq!(
            "Ctrl+Alt".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Modifier(ModKey::Alt),
                modifiers: Modifiers::CTRL | Modifiers::ALT,
            },
        );
        assert_eq!(
            "Ctrl+Alt_L".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Keysym(Keysym::Alt_L),
                modifiers: Modifiers::CTRL | Modifiers::ALT,
            },
        );
    }

    #[test]
    fn parse_normalizes_redundant_modifiers() {
        let key = |text: &str| text.parse::<Key>().unwrap();

        // Modifier triggers can be written with or without the redundant modifier.
        assert_eq!(key("Alt+Alt_L"), key("Alt_L"));
        assert_eq!(key("Alt+Alt_R"), key("Alt_R"));
        assert_eq!(key("Alt+Alt"), key("Alt"));
        assert_eq!(key("Alt+Alt+Alt_L"), key("Alt_L"));
        assert_eq!(key("Ctrl+Shift+Control_L"), key("Shift+Control_L"));
        assert_eq!(key("Mod+Mod"), key("Mod"));

        // Duplicate modifiers are fine with non-modifier triggers.
        assert_eq!(key("Alt+Alt+Q"), key("Alt+Q"));
        assert_eq!(key("Mod+Mod+Q"), key("Mod+Q"));

        // Still works if spelled differently.
        assert_eq!(key("Ctrl+Control+Q"), key("Ctrl+Q"));
        assert_eq!(key("Super+Win+Q"), key("Super+Q"));
    }

    #[test]
    fn parse_modifier_trigger_includes_implied_modifier() {
        // The modifier that the trigger implies is part of the key.
        assert_eq!(
            "Alt_L".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Keysym(Keysym::Alt_L),
                modifiers: Modifiers::ALT,
            },
        );
        assert_eq!(
            "Alt+Alt".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::Modifier(ModKey::Alt),
                modifiers: Modifiers::ALT,
            },
        );
        // `Mod` is only resolved at runtime, so no trigger implies it.
        assert_eq!(
            "Alt+Mod".parse::<Key>().unwrap(),
            Key {
                trigger: Trigger::CompositorMod,
                modifiers: Modifiers::ALT | Modifiers::COMPOSITOR,
            },
        );
    }

    #[test]
    fn key_conflicts() {
        let key = |text: &str| text.parse::<Key>().unwrap();

        // Alt_L and Alt_R conflict with Alt, and vice versa.
        let alt = key("Alt");
        let alt_l = key("Alt_L");
        let alt_r = key("Alt_R");
        assert!(alt.conflicts_with(&alt_l));
        assert!(alt.conflicts_with(&alt_r));
        assert!(alt_l.conflicts_with(&alt));
        assert!(alt_r.conflicts_with(&alt));

        // The left and right keysyms are different keys.
        assert!(!alt_l.conflicts_with(&alt_r));

        // Different modifiers mean different binds, even for the same trigger.
        assert!(!alt.conflicts_with(&key("Ctrl+Alt_L")));

        // Non-overlapping triggers don't conflict, even with the same modifiers.
        assert!(!key("Mod+Q").conflicts_with(&key("Mod+L")));
        assert!(!key("Q").conflicts_with(&key("Ctrl")));

        // Identical keys are duplicates.
        assert!(key("Q").conflicts_with(&key("Q")));
        assert!(alt.conflicts_with(&alt));

        // The compositor mod key is only resolved at runtime, so `Mod` isn't compared against the
        // mod key's own spellings.
        let compositor_mod = key("Mod");
        assert!(!compositor_mod.conflicts_with(&key("Super_L")));
        assert!(!compositor_mod.conflicts_with(&key("Super")));

        // Generic-modifier-only keys are order-independent.
        assert!(key("Ctrl+Alt").conflicts_with(&key("Alt+Ctrl")));
        assert!(key("Mod+Shift+Alt").conflicts_with(&key("Shift+Alt+Mod")));
        assert!(key("Ctrl+Alt").conflicts_with(&key("Alt+Control_L")));
        assert!(key("Ctrl+Alt_L").conflicts_with(&key("Alt+Ctrl")));

        assert!(!key("Ctrl+Alt").conflicts_with(&key("Ctrl+Alt+A")));
    }

    #[test]
    fn null_byte() {
        // Shouldn't panic.
        let _ = "W\0".parse::<Key>();
    }
}
