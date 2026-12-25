use niri_config::{Action, Config};

use super::*;

#[test]
fn stopping_a_cast_does_nothing_where_there_are_none() {
    // As over the IPC, in a session without the D-Bus service that makes PipeWire's.
    let mut f = Fixture::with_config(Config::default());
    f.add_output(1, (1920, 1080));
    #[cfg(feature = "dbus")]
    assert!(f.niri().dbus.is_none());
    f.niri_state().do_action(Action::StopCast(4), false);
}
