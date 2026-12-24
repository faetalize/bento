use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::sync::atomic::Ordering;
use std::time::Duration;

use calloop::generic::Generic;
use calloop::{EventLoop, Interest, LoopHandle, Mode, PostAction, RegistrationToken};
use niri_config::Config;
use smithay::input::tablet::{TabletDescriptor, TabletSeatTrait};
use smithay::output::Output;

use super::client::{Client, ClientId};
use super::server::Server;
use crate::niri::{NewClient, Niri};

pub struct Fixture {
    pub event_loop: EventLoop<'static, State>,
    pub handle: LoopHandle<'static, State>,
    pub state: State,
    /// Where the fixture hears from the server's event loop.
    server_source: RegistrationToken,
    /// Tablets plugged in, which every new server finds as it starts.
    tablets: Vec<TabletDescriptor>,
}

pub struct State {
    pub server: Server,
    pub clients: Vec<Client>,
}

impl Fixture {
    pub fn new() -> Self {
        Self::with_config(Config::default())
    }

    pub fn with_config(config: Config) -> Self {
        let event_loop = EventLoop::try_new().unwrap();
        let handle = event_loop.handle();

        let server = Server::new(config);
        let server_source = Self::listen_to(&handle, &server);

        let state = State {
            server,
            clients: Vec::new(),
        };

        Self {
            event_loop,
            handle,
            state,
            server_source,
            tablets: Vec::new(),
        }
    }

    fn listen_to(handle: &LoopHandle<'static, State>, server: &Server) -> RegistrationToken {
        let fd = server.event_loop.as_fd().try_clone_to_owned().unwrap();
        let source = Generic::new(fd, Interest::READ, Mode::Level);
        handle
            .insert_source(source, |_, _, state: &mut State| {
                state.server.dispatch();
                Ok(PostAction::Continue)
            })
            .unwrap()
    }

    /// Restarts the server the way updating bento does: a new bento, with the default config and
    /// `outputs`, carries on with the clients of the old one. Returns how many clients it carried
    /// over.
    pub fn restart_server(&mut self, outputs: &[(u8, (u16, u16))]) -> usize {
        self.restart_server_with(Config::default(), outputs)
    }

    /// Restarts the server like `restart_server`, with `config`.
    pub fn restart_server_with(&mut self, config: Config, outputs: &[(u8, (u16, u16))]) -> usize {
        self.restart_server_adjusting(config, outputs, |_| ())
    }

    /// Restarts the server like `restart_server_with`, with `adjust` changing the apps on their
    /// way.
    pub fn restart_server_adjusting(
        &mut self,
        config: Config,
        outputs: &[(u8, (u16, u16))],
        adjust: impl FnOnce(&mut crate::handover::AppsInTransit),
    ) -> usize {
        let mut apps = self.state.server.state.hand_over_apps_for_test();
        adjust(&mut apps);
        self.start_server_with(config, outputs, apps)
    }

    /// Puts a new bento in the place of the server, whose clients `apps` came from it or from a
    /// build it handed over to. Returns how many the new one carries on with.
    pub fn restart_server_to(
        &mut self,
        apps: crate::handover::AppsInTransit,
        outputs: &[(u8, (u16, u16))],
    ) -> usize {
        self.start_server_with(Config::default(), outputs, apps)
    }

    fn start_server_with(
        &mut self,
        config: Config,
        outputs: &[(u8, (u16, u16))],
        apps: crate::handover::AppsInTransit,
    ) -> usize {
        self.handle.remove(self.server_source);
        let old = std::mem::replace(&mut self.state.server, Server::new(config));
        drop(old);

        let server = &mut self.state.server;
        if let Some(recorder) = server.state.niri.recorder {
            crate::handover::set_live_recorder(recorder);
        }
        for &(n, size) in outputs {
            server
                .state
                .backend
                .headless()
                .add_output(&mut server.state.niri, n, size);
        }
        // As libinput finds them on startup, before the apps come over.
        for desc in &self.tablets {
            let niri = &server.state.niri;
            niri.seat
                .tablet_seat()
                .add_wp_tablet(&niri.display_handle, desc);
        }
        let carried =
            crate::handover::restore_apps_for_test(&mut server.event_loop, &mut server.state, apps);
        self.server_source = Self::listen_to(&self.handle, &self.state.server);
        carried
    }

    pub fn dispatch(&mut self) {
        self.event_loop
            .dispatch(Duration::ZERO, &mut self.state)
            .unwrap();
    }

    pub fn niri_state(&mut self) -> &mut crate::niri::State {
        &mut self.state.server.state
    }

    pub fn niri(&mut self) -> &mut Niri {
        &mut self.niri_state().niri
    }

    pub fn niri_output(&self, n: u8) -> Output {
        let niri = &self.state.server.state.niri;
        let idx = usize::from(n - 1);
        let output = niri.global_space.outputs().nth(idx).unwrap();
        output.clone()
    }

    pub fn niri_focus_output(&mut self, n: u8) {
        let niri = &mut self.state.server.state.niri;
        let idx = usize::from(n - 1);
        let output = niri.global_space.outputs().nth(idx).unwrap();
        niri.layout.focus_output(output);
    }

    pub fn add_output(&mut self, n: u8, size: (u16, u16)) {
        let state = self.niri_state();
        let niri = &mut state.niri;
        state.backend.headless().add_output(niri, n, size);
    }

    /// Plugs in a tablet called `name`.
    pub fn add_tablet(&mut self, name: &str) {
        let desc = TabletDescriptor {
            name: name.to_owned(),
            usb_id: None,
            syspath: None,
        };
        let niri = &self.niri_state().niri;
        let tablet_seat = niri.seat.tablet_seat();
        tablet_seat.add_wp_tablet(&niri.display_handle, &desc);
        self.tablets.push(desc);
    }

    pub fn add_client(&mut self) -> ClientId {
        self.add_client_as(false, None)
    }

    /// Adds a client the way security-context connects a sandboxed app, with the app id its
    /// sandbox engine named.
    pub fn add_sandboxed_client(&mut self, app_id: Option<&str>) -> ClientId {
        self.add_client_as(true, app_id.map(String::from))
    }

    fn add_client_as(&mut self, restricted: bool, app_id: Option<String>) -> ClientId {
        let (sock1, sock2) = UnixStream::pair().unwrap();
        self.niri().insert_client(NewClient {
            client: sock1,
            restricted,
            credentials_unknown: false,
            app_id,
        });

        let client = Client::new(sock2);
        let id = client.id;

        let fd = client.event_loop.as_fd().try_clone_to_owned().unwrap();
        let source = Generic::new(fd, Interest::READ, Mode::Level);
        self.handle
            .insert_source(source, move |_, _, state: &mut State| {
                state.client(id).dispatch();
                Ok(PostAction::Continue)
            })
            .unwrap();

        self.state.clients.push(client);
        self.roundtrip(id);
        id
    }

    pub fn client(&mut self, id: ClientId) -> &mut Client {
        self.state.client(id)
    }

    pub fn roundtrip(&mut self, id: ClientId) {
        let client = self.state.client(id);
        let data = client.send_sync();
        while !data.done.load(Ordering::Relaxed) {
            self.dispatch();
        }
    }

    /// Roundtrip twice in a row.
    ///
    /// For some reason, when running tests on many threads at once, a single roundtrip is
    /// sometimes not sufficient to get the configure events to the client.
    ///
    /// I suspect that this is because these configure events are sent from the niri loop callback,
    /// so they arrive after the sync done event and don't get processed in that client dispatch
    /// cycle. I'm not sure why this would be dependent on multithreading. But if this is indeed
    /// the issue, then a double roundtrip fixes it.
    pub fn double_roundtrip(&mut self, id: ClientId) {
        self.roundtrip(id);
        self.roundtrip(id);
    }
}

impl State {
    pub fn client(&mut self, id: ClientId) -> &mut Client {
        self.clients.iter_mut().find(|c| c.id == id).unwrap()
    }
}
