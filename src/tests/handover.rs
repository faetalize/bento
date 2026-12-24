use std::cell::RefCell;
use std::panic::AssertUnwindSafe;
use std::rc::Rc;
use std::sync::atomic::Ordering;

use niri_config::{Action, Config};
use smithay::reexports::wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::Layer;
use smithay::reexports::wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::Anchor;
use smithay::utils::Rectangle;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::Proxy as _;

use super::client::{ClientId, KeyboardEvent, LayerConfigureProps};
use super::*;
use crate::handover::AppsInTransit;
use crate::niri::State;

/// Titles of the windows in the server's layout.
fn titles(f: &mut Fixture) -> Vec<String> {
    let mut titles: Vec<String> = f
        .niri()
        .layout
        .windows()
        .filter_map(|(_, mapped)| {
            crate::utils::with_toplevel_role(mapped.toplevel(), |role| role.title.clone())
        })
        .collect();
    titles.sort();
    titles
}

/// A roundtrip that gives up when bento doesn't answer, rather than waiting forever.
fn roundtrip_or_fail(f: &mut Fixture, id: ClientId) {
    let data = f.client(id).send_sync();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !data.done.load(std::sync::atomic::Ordering::Relaxed) {
        assert!(
            std::time::Instant::now() < deadline,
            "bento didn't answer the app"
        );
        f.dispatch();
    }
}

/// Opens a window titled `title` and shows it.
fn open_window(f: &mut Fixture, id: ClientId, title: &str) -> WlSurface {
    let window = f.client(id).create_window();
    let surface = window.surface.clone();
    window.set_title(title);
    window.commit();
    f.roundtrip(id);
    let window = f.client(id).window(&surface);
    window.attach_new_buffer();
    window.ack_last_and_commit();
    f.double_roundtrip(id);
    surface
}

#[test]
fn an_app_carries_on_in_a_new_bento() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();
    let surface = open_window(&mut f, id, "carried");
    assert_eq!(titles(&mut f), ["carried"]);

    assert_eq!(f.restart_server(&[(1, (1920, 1080))]), 1);

    // The app is still connected, without a protocol error, and its window is in the new bento.
    f.double_roundtrip(id);
    assert_eq!(titles(&mut f), ["carried"]);

    // It goes on as usual: a new configure, acknowledged, and a new buffer.
    let window = f.client(id).window(&surface);
    window.set_title("still here");
    window.attach_new_buffer();
    window.ack_last_and_commit();
    f.double_roundtrip(id);
    assert_eq!(titles(&mut f), ["still here"]);
}

#[test]
fn an_app_carries_on_through_two_restarts() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();
    open_window(&mut f, id, "twice");

    assert_eq!(f.restart_server(&[(1, (1920, 1080))]), 1);
    f.double_roundtrip(id);
    assert_eq!(f.restart_server(&[(1, (1920, 1080))]), 1);
    f.double_roundtrip(id);
    assert_eq!(titles(&mut f), ["twice"]);
}

/// The app's keyboard focus changes since it last looked.
fn focus_changes(f: &mut Fixture, id: ClientId, surface: &WlSurface) -> Vec<&'static str> {
    f.client(id)
        .state
        .recent_keyboard_events(surface)
        .filter_map(|e| match e {
            KeyboardEvent::Enter { .. } => Some("enter"),
            KeyboardEvent::Leave => Some("leave"),
            _ => None,
        })
        .collect()
}

#[test]
fn the_focused_window_gets_the_keyboard_back() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();
    let surface = open_window(&mut f, id, "focused");
    assert_eq!(focus_changes(&mut f, id, &surface), ["enter"]);

    f.restart_server(&[(1, (1920, 1080))]);
    f.double_roundtrip(id);

    // The old bento took the keyboard away, and the new one gave it back, which the app heard.
    assert_eq!(focus_changes(&mut f, id, &surface), ["leave", "enter"]);

    // And it can take it away again.
    f.restart_server(&[(1, (1920, 1080))]);
    f.double_roundtrip(id);
    assert_eq!(focus_changes(&mut f, id, &surface), ["leave", "enter"]);
}

#[test]
fn a_configure_from_the_old_bento_can_be_acknowledged_in_the_new_one() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();
    let surface = open_window(&mut f, id, "late");

    // bento configures the window, and the app hasn't acknowledged it when bento restarts.
    f.client(id).window(&surface).set_fullscreen(None);
    f.double_roundtrip(id);
    let old = f
        .client(id)
        .window(&surface)
        .configures_received
        .last()
        .unwrap()
        .0;

    f.restart_server(&[(1, (1920, 1080))]);

    let window = f.client(id).window(&surface);
    window.xdg_surface.ack_configure(old);
    window.attach_new_buffer();
    window.commit();
    f.double_roundtrip(id);
    assert_eq!(titles(&mut f), ["late"]);
}

#[test]
fn a_panel_carries_on() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();
    let layer = f.client(id).create_layer(None, Layer::Top, "panel");
    let surface = layer.surface.clone();
    layer.set_configure_props(LayerConfigureProps {
        anchor: Some(Anchor::Left | Anchor::Right | Anchor::Top),
        size: Some((0, 50)),
        ..Default::default()
    });
    layer.commit();
    f.roundtrip(id);
    let layer = f.client(id).layer(&surface);
    layer.attach_new_buffer();
    layer.set_size(100, 100);
    layer.ack_last_and_commit();
    f.double_roundtrip(id);
    assert_eq!(f.niri().mapped_layer_surfaces.len(), 1);

    assert_eq!(f.restart_server(&[(1, (1920, 1080))]), 1);
    f.double_roundtrip(id);
    assert_eq!(f.niri().mapped_layer_surfaces.len(), 1);

    let layer = f.client(id).layer(&surface);
    layer.attach_new_buffer();
    layer.ack_last_and_commit();
    f.double_roundtrip(id);
    assert_eq!(f.niri().mapped_layer_surfaces.len(), 1);
}

/// Apps reuse the ids of objects they destroyed, and libwayland's client library hands out the
/// one freed last first, however high it is.
#[test]
fn an_app_can_reuse_any_id_it_freed() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();
    open_window(&mut f, id, "a");

    // Callbacks that bento ends right away, which frees their ids.
    let client = f.client(id);
    let freed = (0..5)
        .map(|_| {
            let data = std::sync::Arc::new(super::client::SyncData::default());
            client.display.sync(&client.qh, data).id().protocol_id()
        })
        .max()
        .unwrap();
    client.connection.flush().unwrap();
    f.double_roundtrip(id);

    assert_eq!(f.restart_server(&[(1, (1920, 1080))]), 1);
    f.double_roundtrip(id);

    // A region under the highest freed id, as libwayland's client library would number it. This
    // client's library numbers objects otherwise, so the request goes out by hand.
    let client = f.client(id);
    let compositor = client.state.compositor.as_ref().unwrap().id().protocol_id();
    let mut create_region = Vec::new();
    create_region.extend(compositor.to_ne_bytes());
    create_region.extend(((12u32 << 16) | 1).to_ne_bytes());
    create_region.extend(freed.to_ne_bytes());
    client.connection.flush().unwrap();
    let backend = client.connection.backend();
    let socket = backend.poll_fd();
    let written = smithay::reexports::rustix::io::write(socket, &create_region).unwrap();
    assert_eq!(written, 12);
    f.double_roundtrip(id);
    assert_eq!(titles(&mut f), ["a"]);
}

/// What bento sends the replay's connection, before the app's socket takes its place, stays
/// with the replay, however much of it there is.
#[test]
fn what_bento_sends_the_replay_stays_with_it() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();
    open_window(&mut f, id, "a");

    // As the replays of other apps do: a lot to say, a little at a time.
    crate::handover::before_swap_for_test(|event_loop, state| {
        let toplevel = state.niri.xdg_shell_state.toplevel_surfaces()[0].clone();
        for _ in 0..2000 {
            toplevel.send_configure();
            let _ = state.niri.display_handle.flush_clients();
            event_loop
                .dispatch(Some(std::time::Duration::ZERO), state)
                .unwrap();
        }
    });
    assert_eq!(f.restart_server(&[(1, (1920, 1080))]), 1);
    f.double_roundtrip(id);
    f.double_roundtrip(id);
    assert_eq!(titles(&mut f), ["a"]);
}

/// The replay ends with requests that take more than bento reads at once.
#[test]
fn a_long_replay_is_read_to_the_end() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();
    let surface = open_window(&mut f, id, "a");
    let title = "t".repeat(3900);
    let app_id = "a".repeat(3900);
    let window = f.client(id).window(&surface);
    window.set_title(&title);
    window.xdg_toplevel.set_app_id(app_id.clone());
    window.commit();
    f.double_roundtrip(id);

    assert_eq!(f.restart_server(&[(1, (1920, 1080))]), 1);
    roundtrip_or_fail(&mut f, id);
    f.double_roundtrip(id);
    let app_ids: Vec<Option<String>> = f
        .niri()
        .layout
        .windows()
        .map(|(_, mapped)| {
            crate::utils::with_toplevel_role(mapped.toplevel(), |role| role.app_id.clone())
        })
        .collect();
    assert_eq!(titles(&mut f), [title]);
    assert_eq!(app_ids, [Some(app_id)]);
}

/// A window carried over names its app's process, not bento's.
#[test]
fn a_window_carried_over_names_its_app() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();
    open_window(&mut f, id, "a");

    let outputs = [(1, (1920, 1080))];
    let carried = f.restart_server_adjusting(Config::default(), &outputs, |apps| {
        apps.set_pid_for_test(4242);
    });
    assert_eq!(carried, 1);
    f.double_roundtrip(id);
    let pids: Vec<Option<i32>> = f
        .niri()
        .layout
        .windows()
        .map(|(_, mapped)| mapped.credentials().map(|c| c.pid))
        .collect();
    assert_eq!(pids, [Some(4242)]);
}

/// bento keeps an empty workspace while it's shown, and a restart brings it back shown.
#[test]
fn an_empty_workspace_that_was_shown_comes_back() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();
    open_window(&mut f, id, "a");
    act(&mut f, id, Action::MoveWindowToWorkspaceDown(true));
    act(&mut f, id, Action::FocusWorkspaceUp);

    let workspaces = |f: &mut Fixture| -> Vec<(u64, usize)> {
        f.niri()
            .layout
            .workspaces()
            .map(|(_, idx, ws)| (ws.id().get(), idx))
            .collect()
    };
    let before = workspaces(&mut f);
    assert_eq!(before.len(), 3);
    assert_eq!(shown_workspace(&mut f), 0);

    assert_eq!(f.restart_server(&[(1, (1920, 1080))]), 1);
    f.double_roundtrip(id);
    assert_eq!(workspaces(&mut f), before);
    assert_eq!(shown_workspace(&mut f), 0);
}

/// bento keeps the latest events it sends an app it carried over, to log if the app leaves soon
/// after.
#[test]
fn bento_watches_an_app_it_carried_over() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();
    open_window(&mut f, id, "a");

    assert_eq!(f.restart_server(&[(1, (1920, 1080))]), 1);
    f.double_roundtrip(id);
    let recorder = f.niri().recorder.unwrap();
    let clients = recorder.clients();
    assert_eq!(clients.len(), 1);
    let events = recorder.watched_events(clients[0]).unwrap();
    assert!(events.contains("wl_callback#"), "{events}");
    assert!(events.contains(".done("), "{events}");
}

/// A frame callback the app waits for when the restart comes reaches it, even when bento draws
/// during the replay: the app draws its next frame only once it hears.
#[test]
fn a_pending_frame_callback_reaches_the_app() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();
    let surface = open_window(&mut f, id, "a");

    let client = f.client(id);
    let done = std::sync::Arc::new(super::client::SyncData::default());
    surface.frame(&client.qh, done.clone());
    client.window(&surface).commit();
    f.double_roundtrip(id);
    let pending = |done: &super::client::SyncData| !done.done.load(Ordering::Relaxed);
    assert!(pending(&done));

    crate::handover::before_swap_for_test(|_, state| {
        state.niri.send_frame_callbacks_on_fallback_timer();
    });
    assert_eq!(f.restart_server(&[(1, (1920, 1080))]), 1);
    f.double_roundtrip(id);
    f.niri().send_frame_callbacks_on_fallback_timer();
    f.double_roundtrip(id);
    assert!(!pending(&done), "the app never heard its frame callback");
}

/// An app's tablet works through restarts: the tablets it had go, and it hears of the ones bento
/// has now. What bento made for it during a replay, which it never heard of, doesn't come up
/// later, as an app that's told about an object it doesn't know may give up.
#[test]
fn an_app_keeps_its_tablet_through_restarts() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    f.add_tablet("pen tablet");
    let id = f.add_client();
    open_window(&mut f, id, "a");
    f.client(id).tablet_seat();
    f.double_roundtrip(id);
    assert_eq!(f.client(id).state.tablets.len(), 1);

    for _ in 0..2 {
        assert_eq!(f.restart_server(&[(1, (1920, 1080))]), 1);
        f.double_roundtrip(id);
        f.double_roundtrip(id);
    }
    assert_eq!(f.client(id).state.tablets.len(), 1);
}

/// With two tablets, the app hears of bento's new objects in the order of their ids, as
/// libwayland takes only ids next to the ones it knows.
#[test]
fn an_app_keeps_two_tablets_through_restarts() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    f.add_tablet("pen tablet");
    f.add_tablet("other pen tablet");
    let id = f.add_client();
    open_window(&mut f, id, "a");
    f.client(id).tablet_seat();
    f.double_roundtrip(id);
    assert_eq!(f.client(id).state.tablets.len(), 2);

    for _ in 0..2 {
        assert_eq!(f.restart_server(&[(1, (1920, 1080))]), 1);
        f.double_roundtrip(id);
        f.double_roundtrip(id);
    }
    assert_eq!(f.client(id).state.tablets.len(), 2);
}

/// The app that has the clipboard keeps it through a restart: when bento then puts something of
/// its own there, like a screenshot, the app hears it lost it. Until it does, it pastes what it
/// copied itself.
#[test]
fn the_clipboard_stays_with_its_app() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();
    open_window(&mut f, id, "a");
    let source = f.client(id).copy_text();
    f.double_roundtrip(id);

    assert_eq!(f.restart_server(&[(1, (1920, 1080))]), 1);
    f.double_roundtrip(id);
    {
        let state = f.niri_state();
        let mimes = vec![String::from("image/png")];
        let data: std::sync::Arc<[u8]> = std::sync::Arc::from(&b"png"[..]);
        smithay::wayland::selection::data_device::set_data_device_selection(
            &state.niri.display_handle,
            &state.niri.seat,
            mimes,
            data,
        );
    }
    f.double_roundtrip(id);
    assert_eq!(f.client(id).state.cancelled_sources, [source]);
}

#[test]
fn several_apps_carry_on() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let first = f.add_client();
    let second = f.add_client();
    open_window(&mut f, first, "first");
    open_window(&mut f, second, "second");
    open_window(&mut f, second, "third");

    assert_eq!(f.restart_server(&[(1, (1920, 1080))]), 2);
    f.double_roundtrip(first);
    f.double_roundtrip(second);
    assert_eq!(titles(&mut f), ["first", "second", "third"]);
}

/// Each window's ID, the index of its workspace on its monitor, and whether it floats.
fn placement(f: &mut Fixture) -> Vec<(u64, usize, bool)> {
    let mut placement: Vec<_> = f
        .niri()
        .layout
        .workspaces()
        .flat_map(|(_, idx, ws)| {
            ws.windows()
                .map(move |w| (w.id().get(), idx, ws.is_floating(&w.window)))
                .collect::<Vec<_>>()
        })
        .collect();
    placement.sort();
    placement
}

/// The root each workspace's drawn tree should have, by the workspace's ID, next to the one it
/// has.
fn tree_roots(f: &mut Fixture) -> Vec<(String, String)> {
    f.niri()
        .layout
        .workspaces()
        .map(|(_, _, ws)| {
            let root = ws.scrolling().tree().root_id().to_owned();
            (format!("r{}", ws.id().get()), root)
        })
        .collect()
}

fn focused(f: &mut Fixture) -> Option<u64> {
    f.niri().layout.focus().map(|w| w.id().get())
}

fn shown_workspace(f: &mut Fixture) -> usize {
    let output = f.niri_output(1);
    let mon = f.niri().layout.monitor_for_output(&output).unwrap();
    mon.active_workspace_idx()
}

fn act(f: &mut Fixture, id: ClientId, action: Action) {
    f.niri_state().do_action(action, false);
    f.double_roundtrip(id);
}

fn config_with_engine(engine: &str) -> Config {
    Config::parse_mem(&format!("tiling {{\n    layout \"{engine}\"\n}}\n")).unwrap()
}

/// Opens windows over two workspaces under `engine`, with one floating, restarts, and checks
/// that each comes back where it was, and that the engine's state is as it was.
fn windows_come_back_under(engine: &str) {
    let mut f = Fixture::with_config(config_with_engine(engine));
    f.add_output(1, (1920, 1080));
    let id = f.add_client();
    open_window(&mut f, id, "a");
    open_window(&mut f, id, "b");
    open_window(&mut f, id, "c");
    open_window(&mut f, id, "d");
    // "d" goes down a workspace, and back on the first one, "c" floats.
    act(&mut f, id, Action::MoveWindowToWorkspaceDown(true));
    act(&mut f, id, Action::FocusWorkspaceUp);
    act(&mut f, id, Action::ToggleWindowFloating);

    let before = placement(&mut f);
    let focused_before = focused(&mut f);
    let engine_before = crate::layout::tiling::engine::exposed_state().unwrap();
    assert_eq!(before.iter().filter(|(_, ws, _)| *ws == 1).count(), 1);

    f.restart_server_with(config_with_engine(engine), &[(1, (1920, 1080))]);
    f.double_roundtrip(id);
    f.double_roundtrip(id);

    assert_eq!(placement(&mut f), before);
    assert_eq!(focused(&mut f), focused_before);
    assert_eq!(shown_workspace(&mut f), 0);
    let engine_after = crate::layout::tiling::engine::exposed_state().unwrap();
    assert_eq!(engine_after, engine_before);
    // The engine draws into a workspace's tree by the workspace's ID.
    for (expected, root) in tree_roots(&mut f) {
        assert_eq!(root, expected);
    }
}

#[test]
fn windows_come_back_where_they_were() {
    windows_come_back_under("bento");
}

#[test]
fn windows_come_back_where_they_were_under_niri() {
    windows_come_back_under("niri");
}

#[test]
fn windows_come_back_where_they_were_under_windows11() {
    windows_come_back_under("windows11");
}

/// Where everything is: each workspace with its monitor, whether it's shown and where its camera
/// is, then its windows from left to right with their places.
fn arrangement(f: &mut Fixture) -> Vec<String> {
    let layout = &f.niri().layout;
    let mut lines = Vec::new();
    for (mon, idx, ws) in layout.workspaces() {
        let mon = mon.unwrap();
        let shown = mon.active_workspace_idx() == idx;
        let (id, output, tiling) = (ws.id().get(), mon.output_name(), ws.scrolling());
        let (camera, active) = (tiling.camera_target(), tiling.active_engine_id());
        lines.push(format!(
            "{output} workspace {idx}: id {id}, shown {shown}, camera {camera:?}, active {active:?}"
        ));
        let mut windows: Vec<_> = ws
            .windows()
            .map(|w| (tiling.canvas_rect(&w.window).unwrap(), w.id().get()))
            .collect();
        windows.sort_by(|(a, _), (b, _)| a.loc.x.total_cmp(&b.loc.x));
        lines.extend(
            windows
                .iter()
                .map(|(rect, id)| format!("  window {id} at {rect:?}")),
        );
    }
    lines
}

/// Checks that the focused window is where the camera looks.
fn check_focus_in_view(f: &mut Fixture) {
    let layout = &f.niri().layout;
    let window = &layout.focus().expect("a window has the focus").window;
    let (_, _, ws) = layout
        .workspaces()
        .find(|(_, _, ws)| ws.has_window(window))
        .unwrap();
    let tiling = ws.scrolling();
    let rect = tiling.canvas_rect(window).unwrap();
    let view = Rectangle::new(tiling.camera_target(), tiling.view_size());
    assert!(
        view.overlaps(rect),
        "the focused window is at {rect:?}, out of the view, {view:?}"
    );
}

/// The engine's state with its workspaces and windows by ID. It lists them in the order it learned
/// of them, which is by monitor after a restart, and says nothing about where they are.
fn engine_state_by_id() -> serde_json::Value {
    let mut state = crate::layout::tiling::engine::exposed_state().unwrap();
    for list in ["workspaces", "windows"] {
        if let Some(list) = state.get_mut(list).and_then(|list| list.as_array_mut()) {
            list.sort_by_key(|item| item["id"].as_u64());
        }
    }
    state
}

/// Opens windows on two monitors under `engine`, more of them on the first one's second workspace
/// than fit the view, restarts, and checks that all of it is as it was, and that the layout, the
/// engine and what's drawn agree.
fn monitors_come_back_under(engine: &str) {
    let outputs = [(1, (1920, 1080)), (2, (1280, 720))];
    let mut f = Fixture::with_config(config_with_engine(engine));
    for (n, size) in outputs {
        f.add_output(n, size);
    }
    let id = f.add_client();
    // The app on the second monitor comes back first, as the one that connected first.
    f.niri_focus_output(2);
    open_window(&mut f, id, "second monitor");
    let id = f.add_client();
    f.niri_focus_output(1);
    open_window(&mut f, id, "a");
    open_window(&mut f, id, "b");
    act(&mut f, id, Action::MoveWindowToWorkspaceDown(true));
    for title in ["c", "d", "e"] {
        open_window(&mut f, id, title);
    }
    f.niri().layout.verify_invariants();
    check_focus_in_view(&mut f);

    let before = arrangement(&mut f);
    let focused_before = focused(&mut f);
    let engine_before = engine_state_by_id();

    f.restart_server_with(config_with_engine(engine), &outputs);
    f.double_roundtrip(id);
    f.double_roundtrip(id);

    let after = arrangement(&mut f);
    assert!(after == before, "after: {after:#?}\nbefore: {before:#?}");
    assert_eq!(focused(&mut f), focused_before);
    let engine_after = engine_state_by_id();
    assert_eq!(engine_after, engine_before);
    f.niri().layout.verify_invariants();
    check_focus_in_view(&mut f);
}

#[test]
fn monitors_come_back_as_they_were() {
    monitors_come_back_under("bento");
}

#[test]
fn monitors_come_back_as_they_were_under_niri() {
    monitors_come_back_under("niri");
}

#[test]
fn monitors_come_back_as_they_were_under_windows11() {
    monitors_come_back_under("windows11");
}

#[test]
fn letting_go_of_the_focus_unmarks_the_focused_window() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();
    open_window(&mut f, id, "a");
    open_window(&mut f, id, "b");
    assert_eq!(
        f.niri()
            .layout
            .windows()
            .filter(|(_, m)| m.is_focused())
            .count(),
        1
    );

    // A restore lets go of the focus, then gives it to the window that had it before the
    // restart, which isn't necessarily the one that had it during the replay.
    crate::handover::forget_focus_for_test(f.niri_state());
    let a = f
        .niri()
        .layout
        .windows()
        .map(|(_, m)| m.window.clone())
        .find(|w| {
            w.toplevel().is_some_and(|t| {
                crate::utils::with_toplevel_role(t, |r| r.title.as_deref() == Some("a"))
            })
        })
        .unwrap();
    f.niri().layout.activate_window(&a);
    f.niri_state().update_keyboard_focus();

    let focused: Vec<u64> = f
        .niri()
        .layout
        .windows()
        .filter(|(_, m)| m.is_focused())
        .map(|(_, m)| m.id().get())
        .collect();
    assert_eq!(focused.len(), 1, "focused: {focused:?}");
}

/// Has an app with two windows and another with one, on two workspaces, go to a new build of bento
/// that panics where `panic_at` has it, and carries on in the previous one.
fn a_panic_hands_the_apps_back(panic_at: impl FnOnce(PanicHook)) {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let first = f.add_client();
    let second = f.add_client();
    open_window(&mut f, first, "a");
    open_window(&mut f, first, "b");
    act(&mut f, first, Action::FocusWorkspaceDown);
    open_window(&mut f, second, "c");
    let before = placement(&mut f);

    let handed_back = Rc::new(RefCell::new(None));
    let slot = handed_back.clone();
    panic_at(Box::new(move |_, _| {
        // bento's panic hook gathers this before anything unwinds.
        *slot.borrow_mut() = Some(AppsInTransit::after_panic());
        // Without the panic message, which would look like a failure.
        std::panic::resume_unwind(Box::new("this build is broken"));
    }));
    let outputs = [(1, (1920, 1080))];
    let restart = AssertUnwindSafe(|| f.restart_server(&outputs));
    assert!(std::panic::catch_unwind(restart).is_err());

    let handed_back = handed_back.take().unwrap();
    assert_eq!(f.restart_server_to(handed_back, &outputs), 2);
    f.double_roundtrip(first);
    f.double_roundtrip(second);
    assert_eq!(titles(&mut f), ["a", "b", "c"]);
    assert_eq!(placement(&mut f), before);

    // They can go on to another build.
    assert_eq!(f.restart_server(&outputs), 2);
    f.double_roundtrip(first);
    f.double_roundtrip(second);
    assert_eq!(placement(&mut f), before);
}

type PanicHook = Box<dyn FnOnce(&mut calloop::EventLoop<'static, State>, &mut State)>;

/// The replays' connections stand for the apps then, whose own sockets nothing uses yet.
#[test]
fn apps_go_back_when_the_new_bento_panics_before_they_take_over() {
    a_panic_hands_the_apps_back(|hook| crate::handover::before_swap_for_test(hook));
}

#[test]
fn apps_go_back_when_the_new_bento_panics_as_they_take_over() {
    a_panic_hands_the_apps_back(|hook| crate::handover::after_first_swap_for_test(hook));
}
