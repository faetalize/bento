//! Where the computer is, as GeoClue finds it from the networks around it.
//!
//! GeoClue answers an app only while an agent, a program of the user's session that its
//! configuration trusts, is there to say which apps may ask. Where none is, this becomes one,
//! which takes bento's file in GeoClue's configuration, and lets nothing but bento ask.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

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
        let bus = dbus::bus(BusType::System)
            .await
            .ok_or("The system's message bus can't be reached")?;
        let this = Rc::new(Self {
            bus: bus.clone(),
            client: RefCell::default(),
            watch: RefCell::default(),
            agent: RefCell::default(),
            stopped: Cell::new(false),
        });
        let client = call(&bus, MANAGER_PATH, MANAGER, "CreateClient", None)
            .await
            .map_err(|_| "GeoClue, which finds where you are, isn't there")?
            .child_value(0)
            .str()
            .unwrap_or_default()
            .to_owned();
        *this.client.borrow_mut() = Some(client.clone());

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
        let mut started = call(&bus, &client, CLIENT, "Start", None).await;
        if started.as_ref().is_err_and(denied) && this.become_agent().await {
            started = call(&bus, &client, CLIENT, "Start", None).await;
        }
        match started {
            Ok(_) => Ok(this),
            Err(err) if denied(&err) => Err(String::from(
                "GeoClue doesn't let bento find where you are",
            )),
            Err(err) => Err(message(&err)),
        }
    }

    /// Becomes the agent GeoClue asks about apps, or says it can't be.
    async fn become_agent(&self) -> bool {
        let Some(info) = DBusNodeInfo::for_xml(XML)
            .ok()
            .and_then(|node| node.lookup_interface(AGENT))
        else {
            return false;
        };
        let object = self
            .bus
            .register_object(AGENT_PATH, &info)
            .method_call(|_, _, _, _, _, parameters, invocation| {
                let (app, wanted) = parameters.get::<(String, u32)>().unwrap_or_default();
                invocation.return_value(Some(&authorize(&app, wanted).to_variant()));
            })
            .property(|_, _, _, _, _| EXACT.to_variant())
            .build();
        let Ok(object) = object else { return false };
        *self.agent.borrow_mut() = Some(object);
        let args = Some((ID,).to_variant());
        call(&self.bus, MANAGER_PATH, MANAGER, "AddAgent", args)
            .await
            .inspect_err(|err| eprintln!("bento-services: GeoClue won't have bento ask: {err}"))
            .is_ok()
    }

    fn stop(&self) {
        if self.stopped.replace(true) {
            return;
        }
        self.watch.take();
        if let Some(agent) = self.agent.take() {
            let _ = self.bus.unregister_object(agent);
        }
        let client = self
            .client
            .take()
            .and_then(|client| dbus::object(&client));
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

fn denied(err: &glib::Error) -> bool {
    gio::DBusError::remote_error(err).is_some_and(|name| name == DENIED)
}

fn message(err: &glib::Error) -> String {
    let mut err = err.clone();
    gio::DBusError::strip_remote_error(&mut err);
    err.message().to_owned()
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
}
