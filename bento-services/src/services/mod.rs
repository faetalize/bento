//! The system services bento's shell shows: each one watches its part of the system on the main
//! loop and calls back with its state.

pub mod audio;
pub mod battery;
pub mod bluetooth;
mod cameras;
pub mod clipboard;
pub mod combine;
mod dbus;
pub mod devices;
pub mod equalizer;
pub mod files;
pub mod formats;
mod geoclue;
mod graph;
pub mod media;
pub mod network;
pub mod notifications;
pub mod places;
pub mod polkit;
pub mod power;
pub mod privacy;
mod processes;
pub mod profiles;
pub mod rigs;
pub mod sounds;
pub mod targets;
#[cfg(test)]
mod test_bus;
pub mod time_zone;
pub mod tray;
pub mod weather;
pub mod wifi;

/// Held by a test that runs glib's default main context, which only one thread at a time can.
#[cfg(test)]
static MAIN_CONTEXT: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub use audio::AudioService;
pub use battery::BatteryService;
pub use network::NetworkService;
pub use notifications::{Event as NotificationEvent, Notifications};
pub use tray::{Tray, TrayIcon, TrayItem};
