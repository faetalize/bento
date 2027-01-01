use super::*;
use crate::niri::LockState;

#[test]
fn a_lock_destroyed_before_it_locks_leaves_the_session_unlocked() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();

    let client = f.client(id);
    let manager = client.state.session_lock_manager.as_ref().unwrap();
    let lock = manager.lock(&client.qh, ());
    f.roundtrip(id);
    assert!(matches!(
        f.niri().lock_state,
        LockState::WaitingForSurfaces { .. }
    ));

    lock.destroy();
    f.roundtrip(id);
    assert!(matches!(f.niri().lock_state, LockState::Unlocked));
}
