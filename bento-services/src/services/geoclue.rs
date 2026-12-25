//! Where the computer is, as GeoClue finds it from the networks around it.
//!
//! GeoClue answers an app only while an agent, a program of the user's session that its
//! configuration trusts, is there to say which apps may ask. Where none is, this becomes one,
//! which takes bento's file in GeoClue's configuration, and lets nothing but bento ask.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;
use gio::{
    BusType, DBusConnection, DBusNodeInfo, DBusSignalFlags, RegistrationId, SignalSubscription,
};

use super::dbus;

const GEOCLUE: &str = "org.freedesktop.GeoClue2";
const MANAGER_PATH: &str = "/org/freedesktop/GeoClue2/Manager";
const MANAGER: &str = "org.freedesktop.GeoClue2.Manager";
const CLIENT: &str = "org.freedesktop.GeoClue2.Client";
const LOCATION: &str = "org.freedesktop.GeoClue2.Location";
const AGENT_PATH: &str = "/org/freedesktop/GeoClue2/Agent";
const AGENT: &str = "org.freedesktop.GeoClue2.Agent";
const DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";

/// Who bento is to GeoClue.
const ID: &str = "bento";
/// GeoClue's accuracy levels: to a city, and to where exactly.
const CITY: u32 = 4;
const EXACT: u32 = 8;
/// How far it has to move, in metres, to be told of: no time zone is that small.
const MOVED: u32 = 10_000;

/// How long GeoClue is silent before it's taken to wait for an agent: one that's there answers in
/// a few milliseconds, or in the moment it takes to start as GeoClue does.
const SILENCE: Duration = Duration::from_secs(1);
/// How long it has to answer once it has one.
const ANSWER: Duration = Duration::from_secs(5);

const XML: &str = r#"
<node>
  <interface name="org.freedesktop.GeoClue2.Agent">
    <method name="AuthorizeApp">
      <arg name="desktop_id" type="s" direction="in"/>
      <arg name="req_accuracy_level" type="u" direction="in"/>
      <arg name="authorized" type="b" direction="out"/>
      <arg name="allowed_accuracy_level" type="u" direction="out"/>
    </method>
    <property name="MaxAccuracyLevel" type="u" access="read"/>
  </interface>
</node>"#;

/// Follows where the computer is, until it's dropped.
pub struct Locator {
    bus: DBusConnection,
    client: RefCell<Option<String>>,
    watch: RefCell<Option<SignalSubscription>>,
    agent: RefCell<Option<RegistrationId>>,
    stopped: Cell<bool>,
}

impl Locator {
    /// Calls `found` with the latitude and the longitude, now and as they change. Says why when
    /// GeoClue isn't there or refuses.
    pub async fn start(found: impl Fn(f64, f64) + 'static) -> Result<Rc<Self>, String> {
        Self::start_on(system_bus().await?, found).await
    }

    /// Whether GeoClue would say where the computer is, without asking it to look, or why not.
    pub async fn check() -> Result<(), String> {
        Self::open(system_bus().await?).await.map(|_| ())
    }

    async fn start_on(
        bus: DBusConnection,
        found: impl Fn(f64, f64) + 'static,
    ) -> Result<Rc<Self>, String> {
        let this = Self::open(bus.clone()).await?;
        let client = this.client.borrow().clone().unwrap_or_default();

        let found = Rc::new(found);
        let bus_ = bus.clone();
        let watch = bus.subscribe_to_signal(
            Some(GEOCLUE),
            Some(CLIENT),
            Some("LocationUpdated"),
            Some(&client),
            None,
            DBusSignalFlags::NONE,
            move |signal| {
                let Some((_, new)) = signal
                    .parameters
                    .get::<(glib::variant::ObjectPath, glib::variant::ObjectPath)>()
                else {
                    return;
                };
                let (bus, found) = (bus_.clone(), found.clone());
                glib::spawn_future_local(async move {
                    if let Some((latitude, longitude)) = place(&bus, new.as_str()).await {
                        found(latitude, longitude);
                    }
                });
            },
        );
        *this.watch.borrow_mut() = Some(watch);

        for (property, value) in [
            ("DesktopId", ID.to_variant()),
            ("RequestedAccuracyLevel", CITY.to_variant()),
            ("DistanceThreshold", MOVED.to_variant()),
        ] {
            dbus::set_property(&bus, GEOCLUE, &client, CLIENT, property, value)
                .await
                .map_err(|err| message(&err))?;
        }
        call(&bus, &client, CLIENT, "Start", None)
            .await
            .map_err(|err| message(&err))?;
        Ok(this)
    }

    /// Becomes a client of GeoClue's, which hasn't asked it to look for anything yet.
    async fn open(bus: DBusConnection) -> Result<Rc<Self>, String> {
        let this = Rc::new(Self {
            bus: bus.clone(),
            client: RefCell::default(),
            watch: RefCell::default(),
            agent: RefCell::default(),
            stopped: Cell::new(false),
        });
        // GeoClue doesn't answer until there's an agent, however long that is, and has no way to
        // ask whether there's one: silence says there isn't.
        let mut asked = Box::pin(call(&bus, MANAGER_PATH, MANAGER, "CreateClient", None));
        let client = match glib::future_with_timeout(SILENCE, asked.as_mut()).await {
            Ok(client) => client,
            Err(_) => {
                this.become_agent().await?;
                glib::future_with_timeout(ANSWER, asked)
                    .await
                    .map_err(|_| "GeoClue doesn’t answer")?
            }
        };
        let client = client.map_err(|err| message(&err))?;
        *this.client.borrow_mut() = client.child_value(0).str().map(str::to_owned);
        Ok(this)
    }

    /// Becomes the agent GeoClue asks about apps, or says why it can't be.
    async fn become_agent(&self) -> Result<(), String> {
        let info = DBusNodeInfo::for_xml(XML)
            .ok()
            .and_then(|node| node.lookup_interface(AGENT))
            .ok_or("The agent’s interface doesn’t parse")?;
        let object = self
            .bus
            .register_object(AGENT_PATH, &info)
            .method_call(|_, _, _, _, _, parameters, invocation| {
                let (app, wanted) = parameters.get::<(String, u32)>().unwrap_or_default();
                invocation.return_value(Some(&authorize(&app, wanted).to_variant()));
            })
            .property(|_, _, _, _, _| EXACT.to_variant())
            .build()
            .map_err(|err| message(&err))?;
        *self.agent.borrow_mut() = Some(object);
        let args = Some((ID,).to_variant());
        let added = call(&self.bus, MANAGER_PATH, MANAGER, "AddAgent", args).await;
        added.map(|_| ()).map_err(|err| message(&err))
    }

    fn stop(&self) {
        if self.stopped.replace(true) {
            return;
        }
        self.watch.take();
        if let Some(agent) = self.agent.take() {
            let _ = self.bus.unregister_object(agent);
        }
        let client = self.client.take().and_then(|client| dbus::object(&client));
        if let Some(client) = client {
            let bus = self.bus.clone();
            glib::spawn_future_local(async move {
                let args = Some(dbus::args([client]));
                let _ = call(&bus, MANAGER_PATH, MANAGER, "DeleteClient", args).await;
            });
        }
    }
}

impl Drop for Locator {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Whether `app` may know where the computer is, and how exactly. bento has nowhere to ask the
/// user about others, so they get what they'd get without an agent.
fn authorize(app: &str, wanted: u32) -> (bool, u32) {
    if app == ID {
        (true, wanted)
    } else {
        (false, 0)
    }
}

async fn call(
    bus: &DBusConnection,
    path: &str,
    interface: &str,
    method: &str,
    args: Option<glib::Variant>,
) -> Result<glib::Variant, glib::Error> {
    bus.call_future(
        Some(GEOCLUE),
        path,
        interface,
        method,
        args.as_ref(),
        None,
        gio::DBusCallFlags::NONE,
        -1,
    )
    .await
}

/// What went wrong, for the user.
fn message(err: &glib::Error) -> String {
    if gio::DBusError::remote_error(err).is_some_and(|name| name == DENIED) {
        return String::from("GeoClue doesn’t let bento find where you are");
    }
    if err.matches(gio::DBusError::ServiceUnknown) {
        return String::from("GeoClue, which finds where you are, isn’t installed");
    }
    let mut err = err.clone();
    gio::DBusError::strip_remote_error(&mut err);
    format!("GeoClue says: {}", err.message())
}

async fn system_bus() -> Result<DBusConnection, String> {
    let bus = dbus::bus(BusType::System).await;
    bus.ok_or_else(|| String::from("The system’s message bus can’t be reached"))
}

async fn place(bus: &DBusConnection, path: &str) -> Option<(f64, f64)> {
    let location = dbus::properties(bus, GEOCLUE, path, LOCATION).await.ok()?;
    let latitude = dbus::lookup::<f64>(&location, "Latitude")?;
    let longitude = dbus::lookup::<f64>(&location, "Longitude")?;
    is_place(latitude, longitude).then_some((latitude, longitude))
}

/// Whether it's somewhere: services that know nothing of a network give 0, 0, in the sea.
fn is_place(latitude: f64, longitude: f64) -> bool {
    (-90. ..=90.).contains(&latitude)
        && (-180. ..=180.).contains(&longitude)
        && (latitude.abs() > 0.01 || longitude.abs() > 0.01)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::test_bus::Bus;

    #[test]
    fn only_bento_may_ask_while_it_is_the_agent() {
        assert_eq!(authorize("bento", CITY), (true, CITY));
        assert_eq!(authorize("firefox", EXACT), (false, 0));
    }

    #[test]
    fn nowhere_is_not_a_place() {
        assert!(is_place(64.1355, -21.8954));
        assert!(!is_place(0., 0.));
        assert!(!is_place(f64::NAN, 10.));
        assert!(!is_place(91., 10.));
    }

    const FAKE: &str = r#"
<node>
  <interface name="org.freedesktop.GeoClue2.Manager">
    <method name="CreateClient"><arg type="o" direction="out"/></method>
    <method name="DeleteClient"><arg type="o" direction="in"/></method>
    <method name="AddAgent"><arg type="s" direction="in"/></method>
  </interface>
  <interface name="org.freedesktop.GeoClue2.Client">
    <method name="Start"/>
    <property name="DesktopId" type="s" access="readwrite"/>
    <property name="RequestedAccuracyLevel" type="u" access="readwrite"/>
    <property name="DistanceThreshold" type="u" access="readwrite"/>
  </interface>
  <interface name="org.freedesktop.GeoClue2.Location">
    <property name="Latitude" type="d" access="read"/>
    <property name="Longitude" type="d" access="read"/>
  </interface>
</node>"#;
    const FAKE_CLIENT: &str = "/org/freedesktop/GeoClue2/Client/1";

    /// GeoClue as far as this needs it. Like the real one, it answers who asks for a client only
    /// once there's an agent, however long that takes.
    struct Fake {
        /// Whether its configuration trusts bento.
        trusts: bool,
        agent: Cell<bool>,
        /// How many times it was asked to have an agent.
        asked: Cell<u32>,
        waiting: RefCell<Vec<gio::DBusMethodInvocation>>,
    }

    impl Fake {
        fn start(bus: &DBusConnection, trusts: bool, agent: bool) -> Rc<Self> {
            let this = Rc::new(Self {
                trusts,
                agent: Cell::new(agent),
                asked: Cell::default(),
                waiting: RefCell::default(),
            });
            let node = DBusNodeInfo::for_xml(FAKE).unwrap();
            for (path, interface) in [
                (MANAGER_PATH, MANAGER),
                (FAKE_CLIENT, CLIENT),
                ("/location", LOCATION),
            ] {
                let fake = this.clone();
                bus.register_object(path, &node.lookup_interface(interface).unwrap())
                    .method_call(move |bus, sender, _, _, method, _, invocation| {
                        fake.call(&bus, sender, method, invocation)
                    })
                    .property(|_, _, _, _, name| match name {
                        "Latitude" => 64.1355.to_variant(),
                        _ => (-21.8954).to_variant(),
                    })
                    .set_property(|_, _, _, _, _, _| true)
                    .build()
                    .unwrap();
            }
            let args = (GEOCLUE, 0u32).to_variant();
            bus.call_sync(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "RequestName",
                Some(&args),
                None,
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .unwrap();
            this
        }

        fn call(
            &self,
            bus: &DBusConnection,
            sender: Option<&str>,
            method: &str,
            invocation: gio::DBusMethodInvocation,
        ) {
            let client = || dbus::args([dbus::object(FAKE_CLIENT).unwrap()]);
            match method {
                "CreateClient" if self.agent.get() => invocation.return_value(Some(&client())),
                "CreateClient" => self.waiting.borrow_mut().push(invocation),
                "AddAgent" => {
                    self.asked.set(self.asked.get() + 1);
                    if !self.trusts {
                        invocation.return_dbus_error(DENIED, "bento not allowed to act as agent");
                        return;
                    }
                    self.agent.set(true);
                    invocation.return_value(None);
                    for waiting in self.waiting.take() {
                        waiting.return_value(Some(&client()));
                    }
                }
                "Start" => {
                    invocation.return_value(None);
                    let places = ["/", "/location"].map(|path| dbus::object(path).unwrap());
                    let places = dbus::args(places);
                    bus.emit_signal(
                        sender,
                        FAKE_CLIENT,
                        CLIENT,
                        "LocationUpdated",
                        Some(&places),
                    )
                    .unwrap();
                }
                _ => invocation.return_value(None),
            }
        }
    }

    /// What starting comes to and where the computer is, with a GeoClue that trusts bento or not,
    /// and has an agent already or not; and how many times bento asked to be the agent. Fails
    /// when it takes longer than anyone would wait.
    fn locate(
        name: &str,
        trusts: bool,
        agent: bool,
    ) -> (Result<(), String>, Option<(f64, f64)>, u32) {
        let bus = Bus::start(name);
        let context = glib::MainContext::new();
        let run = || {
            let served = bus.connect();
            let fake = Fake::start(&served, trusts, agent);
            let found = Rc::new(Cell::new(None));
            let at = found.clone();
            let work = async {
                let locator = Locator::start_on(bus.connect(), move |latitude, longitude| {
                    at.set(Some((latitude, longitude)));
                })
                .await;
                while locator.is_ok() && found.get().is_none() {
                    glib::timeout_future(Duration::from_millis(5)).await;
                }
                locator.map(|_| ())
            };
            let limit = Duration::from_secs(5);
            let done = context.block_on(glib::future_with_timeout(limit, work));
            (
                done.expect("GeoClue answers"),
                found.get(),
                fake.asked.get(),
            )
        };
        context.with_thread_default(run).unwrap()
    }

    #[test]
    fn it_becomes_the_agent_geoclue_waits_for() {
        let (started, found, asked) = locate("geoclue-alone", true, false);
        assert_eq!(started, Ok(()));
        assert_eq!(found, Some((64.1355, -21.8954)));
        assert_eq!(asked, 1);
    }

    #[test]
    fn it_leaves_another_agent_be() {
        let (started, found, asked) = locate("geoclue-agent", true, true);
        assert_eq!(started, Ok(()));
        assert!(found.is_some());
        assert_eq!(asked, 0);
    }

    #[test]
    fn it_says_so_at_once_when_geoclue_does_not_trust_it() {
        let (started, found, _) = locate("geoclue-stranger", false, false);
        assert_eq!(
            started.unwrap_err(),
            "GeoClue doesn’t let bento find where you are"
        );
        assert_eq!(found, None);
    }
}
