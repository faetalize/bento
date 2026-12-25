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
mod graph;
pub mod media;
pub mod network;
pub mod notifications;
pub mod places;
pub mod power;
pub mod privacy;
mod processes;
pub mod profiles;
pub mod rigs;
pub mod sounds;
pub mod targets;
pub mod tray;
pub mod weather;
pub mod wifi;

pub use audio::AudioService;
pub use battery::BatteryService;
pub use network::NetworkService;
pub use notifications::{Event as NotificationEvent, Notifications};
pub use tray::{Tray, TrayIcon, TrayItem};
