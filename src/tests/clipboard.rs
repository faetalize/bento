use niri_config::Config;

use super::client::ClientId;
use super::*;

const DATA_CONTROL: [&str; 2] = [
    "zwlr_data_control_manager_v1",
    "ext_data_control_manager_v1",
];

fn data_control_globals(f: &mut Fixture, id: ClientId) -> Vec<String> {
    f.client(id)
        .state
        .globals
        .iter()
        .map(|global| global.interface.clone())
        .filter(|interface| DATA_CONTROL.contains(&interface.as_str()))
        .collect()
}

#[test]
fn allowed_flatpak_apps_get_data_control() {
    let mut config = Config::default();
    config.clipboard.allow_control = vec![String::from("me.proton.Pass")];
    let mut f = Fixture::with_config(config);

    let unrestricted = f.add_client();
    let allowed = f.add_sandboxed_client(Some("me.proton.Pass"));
    let other = f.add_sandboxed_client(Some("org.example.Other"));
    let unnamed = f.add_sandboxed_client(None);

    assert_eq!(data_control_globals(&mut f, unrestricted), DATA_CONTROL);
    assert_eq!(data_control_globals(&mut f, allowed), DATA_CONTROL);
    assert!(data_control_globals(&mut f, other).is_empty());
    assert!(data_control_globals(&mut f, unnamed).is_empty());
}
