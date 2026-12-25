#[macro_use]
extern crate tracing;

#[cfg(feature = "dbus")]
pub mod a11y;
pub mod animation;
pub mod authentication;
pub mod backend;
pub mod capture;
pub mod cli;
pub mod current_monitor;
pub mod cursor;
pub mod data_program;
#[cfg(feature = "dbus")]
pub mod dbus;
pub mod frame_clock;
pub mod handlers;
pub mod handover;
pub mod input;
pub mod ipc;
pub mod layer;
pub mod layout;
pub mod niri;
pub mod protocols;
pub mod render_helpers;
pub mod rubber_band;
pub mod scene;
#[cfg(feature = "xdp-gnome-screencast")]
pub mod screencasting;
pub mod shell;
pub mod ui;
pub mod utils;
pub mod wallpaper;
pub mod window;

#[cfg(test)]
mod tests;
