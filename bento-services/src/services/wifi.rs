//! Wi-Fi, through NetworkManager: whether it's on, the networks around, and joining or leaving
//! one. A network that's new and has a password gets it from the shell, and if joining it fails
//! the connection made for it is removed, so a mistyped password isn't kept. A saved network
//! whose password changed gets the new one from the shell too, kept in its saved connection.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use gio::prelude::*;
use gio::{BusType, DBusConnection, DBusSignalFlags, SignalSubscription};
use glib::{Variant, VariantDict};
use serde_json::{json, Value};

use super::dbus;

const SERVICE: &str = "org.freedesktop.NetworkManager";
const MANAGER: &str = "org.freedesktop.NetworkManager";
const MANAGER_PATH: &str = "/org/freedesktop/NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
const SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
const CONNECTION: &str = "org.freedesktop.NetworkManager.Settings.Connection";

/// `NM_DEVICE_TYPE_WIFI`.
const WIFI: u32 = 2;
/// `NM_DEVICE_STATE_ACTIVATED` and `NM_DEVICE_STATE_FAILED`; the states between
/// `NM_DEVICE_STATE_PREPARE` and activated are joining.
const ACTIVATED: u32 = 100;
const FAILED: u32 = 120;
const PREPARE: u32 = 40;
/// How many networks the shell is told of, strongest first.
const NETWORKS: usize = 16;
/// How long a join may take before it counts as failed.
const JOIN_TIME: Duration = Duration::from_secs(30);

/// An access point's `Flags`: `NM_802_11_AP_FLAGS_PRIVACY`, which alone means WEP.
const PRIVACY: u32 = 0x1;
/// The key management in an access point's `WpaFlags` and `RsnFlags`,
/// `NM_802_11_AP_SEC_KEY_MGMT_*`.
const KEY_MGMT_PSK: u32 = 0x100;
const KEY_MGMT_802_1X: u32 = 0x200;
const KEY_MGMT_SAE: u32 = 0x400;
const KEY_MGMT_OWE: u32 = 0x800;
const KEY_MGMT_EAP_SUITE_B_192: u32 = 0x2000;

/// How a network is secured, by its access point's flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Security {
    Open,
    /// Enhanced Open: encrypted, with no password.
    Owe,
    Wep,
    /// WPA and WPA2 Personal, and WPA3's transition mode, which takes them too.
    Psk,
    /// WPA3 Personal alone.
    Sae,
    /// WPA Enterprise, which signs in with a username and more; the shell can't ask for those.
    Enterprise,
}

impl Security {
    fn from_flags(flags: u32, wpa: u32, rsn: u32) -> Self {
        let keys = wpa | rsn;
        if keys & KEY_MGMT_PSK != 0 {
            Self::Psk
        } else if keys & KEY_MGMT_SAE != 0 {
            Self::Sae
        } else if keys & (KEY_MGMT_802_1X | KEY_MGMT_EAP_SUITE_B_192) != 0 {
            Self::Enterprise
        } else if keys & KEY_MGMT_OWE != 0 {
            Self::Owe
        } else if keys != 0 {
            // WPA of a kind not named above: a password is the likeliest.
            Self::Psk
        } else if flags & PRIVACY != 0 {
            Self::Wep
        } else {
            // Open, or the open half of Enhanced Open's transition mode.
            Self::Open
        }
    }

    /// Whether joining takes a password.
    pub fn has_password(self) -> bool {
        matches!(self, Self::Wep | Self::Psk | Self::Sae)
    }
}

/// A network around, as the shell shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Network {
    pub ssid: String,
    /// From 0 to 100.
    pub strength: u8,
    pub security: Security,
    /// Whether there's a saved connection for it.
    pub known: bool,
    pub active: bool,
}

/// What a read of NetworkManager finds.
struct Read {
    state: State,
    /// The Wi-Fi device's path.
    device: Option<String>,
    /// Saved connections by the SSID they're for.
    known: HashMap<String, String>,
    /// How every network seen is secured, the ones not shown too.
    security: HashMap<String, Security>,
}

/// What the device and NetworkManager say, before it's turned into what the shell shows.
#[derive(Debug, Default, Clone, PartialEq)]
struct State {
    available: bool,
    enabled: bool,
    /// The device's state, `NM_DEVICE_STATE_*`.
    device_state: u32,
    networks: Vec<Network>,
}

/// A join on its way: the network, the connection made for it if it was new, and when it
/// started.
struct Joining {
    /// Tells this join's reply from an earlier one's.
    id: u64,
    ssid: String,
    added: Option<String>,
    /// Whether NetworkManager has answered the call that started it.
    answered: bool,
    started: std::time::Instant,
    /// Whether the device had failed already when it started, from an earlier join, so that
    /// isn't taken for this one failing.
    failed_before: bool,
    /// Whether the device has been seen joining, so a disconnected device after it means it
    /// gave up.
    seen: bool,
}

pub struct WifiService {
    watch: RefCell<Option<dbus::NameWatch>>,
    bus: RefCell<Option<DBusConnection>>,
    subscriptions: RefCell<Vec<SignalSubscription>>,
    device: RefCell<Option<String>>,
    /// Saved connections by the SSID they're for.
    known: RefCell<HashMap<String, String>>,
    /// How every network last seen is secured, by its SSID.
    security: RefCell<HashMap<String, Security>>,
    joining: RefCell<Option<Joining>>,
    /// The next join's id.
    next_join: Cell<u64>,
    /// Joins that failed before NetworkManager answered, so a connection it then says it made
    /// for one is removed.
    failed_unanswered: RefCell<HashSet<u64>>,
    soon: dbus::Soon,
    generation: Cell<u64>,
    state: RefCell<State>,
    on_change: Box<dyn Fn(&Value)>,
}

impl WifiService {
    /// Starts watching Wi-Fi. `on_change` hears the state, and `{ "type": "wifi-error", ssid,
    /// message }` values when joining fails.
    pub fn start(on_change: impl Fn(&Value) + 'static) -> Rc<Self> {
        let this = Rc::new(Self {
            watch: RefCell::default(),
            bus: RefCell::default(),
            subscriptions: RefCell::default(),
            device: RefCell::default(),
            known: RefCell::default(),
            security: RefCell::default(),
            joining: RefCell::default(),
            next_join: Cell::default(),
            failed_unanswered: RefCell::default(),
            soon: dbus::Soon::default(),
            generation: Cell::default(),
            state: RefCell::default(),
            on_change: Box::new(on_change),
        });
        this.publish();
        let (appeared, vanished) = (Rc::downgrade(&this), Rc::downgrade(&this));
        let watch = dbus::watch_name(
            BusType::System,
            SERVICE,
            move |bus| {
                if let Some(this) = appeared.upgrade() {
                    this.appeared(bus);
                }
            },
            move || {
                if let Some(this) = vanished.upgrade() {
                    this.subscriptions.take();
                    this.bus.take();
                    this.device.take();
                    this.generation.set(this.generation.get() + 1);
                    *this.state.borrow_mut() = State::default();
                    this.publish();
                }
            },
        );
        *this.watch.borrow_mut() = Some(watch);
        this
    }

    fn appeared(self: &Rc<Self>, bus: DBusConnection) {
        // Any of NetworkManager's objects changing may change what's shown: the manager, the
        // device, its access points and the saved connections.
        let weak = Rc::downgrade(self);
        let properties = dbus::on_properties_changed(&bus, SERVICE, move |_| {
            if let Some(this) = weak.upgrade() {
                this.refresh_soon();
            }
        });
        let weak = Rc::downgrade(self);
        let signals = bus.subscribe_to_signal(
            Some(SERVICE),
            None,
            None,
            None,
            None,
            DBusSignalFlags::NONE,
            move |signal| {
                let interesting = matches!(
                    signal.signal_name,
                    "AccessPointAdded"
                        | "AccessPointRemoved"
                        | "NewConnection"
                        | "ConnectionRemoved"
                        | "StateChanged"
                        | "DeviceAdded"
                        | "DeviceRemoved"
                );
                if let (true, Some(this)) = (interesting, weak.upgrade()) {
                    this.refresh_soon();
                }
            },
        );
        *self.subscriptions.borrow_mut() = vec![properties, signals];
        *self.bus.borrow_mut() = Some(bus);
        self.refresh();
    }

    fn refresh_soon(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.soon.ask(Duration::from_millis(400), move || {
            if let Some(this) = weak.upgrade() {
                this.refresh();
            }
        });
    }

    fn refresh(self: &Rc<Self>) {
        let Some(bus) = self.bus.borrow().clone() else {
            return;
        };
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let read = read(&bus).await;
            let Some(this) = weak.upgrade() else { return };
            if this.generation.get() != generation {
                return;
            }
            let Read {
                state,
                device,
                known,
                security,
            } = read;
            *this.device.borrow_mut() = device;
            *this.known.borrow_mut() = known;
            *this.security.borrow_mut() = security;
            this.follow_join(&state);
            let changed = *this.state.borrow() != state;
            *this.state.borrow_mut() = state;
            if changed {
                this.publish();
            }
        });
    }

    /// Ends a join that worked or failed, removing a new network's connection if it failed.
    fn follow_join(self: &Rc<Self>, state: &State) {
        let mut joining = self.joining.borrow_mut();
        let Some(join) = joining.as_mut() else { return };
        let active = state
            .networks
            .iter()
            .any(|n| n.active && n.ssid == join.ssid);
        if active && state.device_state == ACTIVATED {
            *joining = None;
            return;
        }
        let busy = (PREPARE..ACTIVATED).contains(&state.device_state);
        join.seen |= busy;
        let failed = (state.device_state == FAILED && (join.seen || !join.failed_before))
            || (join.seen && !busy && !active)
            || join.started.elapsed() > JOIN_TIME;
        if !failed {
            return;
        }
        let join = joining.take().unwrap();
        drop(joining);
        if !join.answered {
            // The connection made for it, if one was, comes with the answer.
            self.failed_unanswered.borrow_mut().insert(join.id);
        }
        if let Some(added) = join.added {
            self.delete(added);
        }
        (self.on_change)(&json!({
            "type": "wifi-error",
            "ssid": join.ssid,
            "message": "Couldn't join the network. Check its password.",
        }));
    }

    /// NetworkManager's answer to join `id`'s call: the connection it made, if it was new, or
    /// what went wrong. Only the join still on its way takes it, so a slow answer to one left for
    /// another doesn't end or change the other. Gives a connection made for a join that already
    /// failed, to remove.
    fn answered(
        self: &Rc<Self>,
        id: u64,
        ssid: &str,
        reply: Result<Option<String>, String>,
    ) -> Option<String> {
        let failed_already = self.failed_unanswered.borrow_mut().remove(&id);
        let current = self
            .joining
            .borrow()
            .as_ref()
            .is_some_and(|join| join.id == id);
        match reply {
            Ok(added) if current => {
                if let Some(join) = self.joining.borrow_mut().as_mut() {
                    join.added = added;
                    join.answered = true;
                }
                None
            }
            // It failed before this came, so what was made for it goes.
            Ok(Some(added)) if failed_already => Some(added),
            // It joined, or was left for another network: a connection made for it may well
            // work, and a wrong password can be typed again.
            Ok(_) => None,
            Err(message) => {
                if current {
                    self.joining.take();
                    self.publish();
                    (self.on_change)(&json!({
                        "type": "wifi-error", "ssid": ssid, "message": message,
                    }));
                }
                None
            }
        }
    }

    /// Removes the saved connection at `path`.
    fn delete(&self, path: String) {
        let Some(bus) = self.bus.borrow().clone() else {
            return;
        };
        glib::spawn_future_local(async move {
            let _ = dbus::call(&bus, SERVICE, &path, CONNECTION, "Delete", None).await;
        });
    }

    fn publish(&self) {
        let state = self.state.borrow();
        let networks: Vec<Value> = state
            .networks
            .iter()
            .map(|n| {
                json!({
                    "ssid": n.ssid, "strength": n.strength,
                    "secure": n.security.has_password(),
                    "enterprise": n.security == Security::Enterprise,
                    "known": n.known, "active": n.active,
                })
            })
            .collect();
        let joining = self.joining.borrow().as_ref().map(|join| join.ssid.clone());
        (self.on_change)(&json!({
            "type": "wifi",
            "available": state.available,
            "enabled": state.enabled,
            "joining": joining,
            "networks": networks,
        }));
    }

    fn with_bus(self: &Rc<Self>, f: impl AsyncFnOnce(DBusConnection, Rc<Self>) + 'static) {
        let Some(bus) = self.bus.borrow().clone() else {
            return;
        };
        let this = self.clone();
        glib::spawn_future_local(async move { f(bus, this).await });
    }

    /// Turns Wi-Fi on or off.
    pub fn enable(self: &Rc<Self>, on: bool) {
        self.with_bus(async move |bus, _| {
            let value = on.to_variant();
            let _ = dbus::set_property(
                &bus,
                SERVICE,
                MANAGER_PATH,
                MANAGER,
                "WirelessEnabled",
                value,
            )
            .await;
        });
    }

    /// Looks for networks again.
    pub fn scan(self: &Rc<Self>) {
        let Some(device) = self.device.borrow().clone() else {
            return;
        };
        self.with_bus(async move |bus, _| {
            // NetworkManager refuses scans too close together, which is fine, so it isn't logged.
            let _ = bus
                .call_future(
                    Some(SERVICE),
                    &device,
                    WIRELESS,
                    "RequestScan",
                    Some(&scan_args()),
                    None,
                    gio::DBusCallFlags::NONE,
                    -1,
                )
                .await;
        });
    }

    /// Joins the network `ssid`, with `password` if it's new and has one, or if it's saved and
    /// its password changed.
    pub fn join(self: &Rc<Self>, ssid: String, password: Option<String>) {
        let Some(device) = self.device.borrow().clone() else {
            return;
        };
        let known = self.known.borrow().get(&ssid).cloned();
        // From every network seen, not only those shown. One not seen lately is secured if a
        // password came for it.
        let security =
            self.security
                .borrow()
                .get(&ssid)
                .copied()
                .unwrap_or(if password.is_some() {
                    Security::Psk
                } else {
                    Security::Open
                });
        let id = self.next_join.get();
        self.next_join.set(id + 1);
        *self.joining.borrow_mut() = Some(Joining {
            id,
            ssid: ssid.clone(),
            added: None,
            answered: false,
            started: std::time::Instant::now(),
            failed_before: self.state.borrow().device_state == FAILED,
            seen: false,
        });
        self.publish();
        self.with_bus(async move |bus, this| {
            let reply = start_join(&bus, &ssid, &device, known, security, password).await;
            if let Some(failed) = this.answered(id, &ssid, reply) {
                this.delete(failed);
            }
            this.refresh_soon();
        });
    }

    /// Leaves the network the device is on.
    pub fn disconnect(self: &Rc<Self>) {
        let Some(device) = self.device.borrow().clone() else {
            return;
        };
        self.with_bus(async move |bus, _| {
            let _ = dbus::call(&bus, SERVICE, &device, DEVICE, "Disconnect", None).await;
        });
    }

    /// Forgets the saved connection for `ssid`.
    pub fn forget(self: &Rc<Self>, ssid: &str) {
        let Some(connection) = self.known.borrow().get(ssid).cloned() else {
            return;
        };
        self.with_bus(async move |bus, _| {
            let _ = dbus::call(&bus, SERVICE, &connection, CONNECTION, "Delete", None).await;
        });
    }
}

/// Asks NetworkManager to join `ssid` on `device`: by its saved `known` connection, with
/// `password` put in it first if one came, or by a new connection. Gives the new connection's
/// path, or what went wrong.
async fn start_join(
    bus: &DBusConnection,
    ssid: &str,
    device: &str,
    known: Option<String>,
    security: Security,
    password: Option<String>,
) -> Result<Option<String>, String> {
    let manager = async |method: &str, args: Option<Variant>| {
        let args =
            args.ok_or_else(|| String::from("NetworkManager gave a path that isn't one."))?;
        dbus::call(bus, SERVICE, MANAGER_PATH, MANAGER, method, Some(args))
            .await
            .map_err(|err| err.message().to_owned())
    };
    match known {
        Some(connection) => {
            if let Some(password) = password {
                set_password(bus, &connection, security, &password).await?;
            }
            manager("ActivateConnection", activate_args(&connection, device)).await?;
            Ok(None)
        }
        None => {
            let settings = new_connection(ssid, security, password.as_deref())?;
            let reply = manager(
                "AddAndActivateConnection",
                add_and_activate_args(settings, device),
            )
            .await?;
            Ok(reply.child_value(0).str().map(String::from))
        }
    }
}

/// Puts `password` in the saved connection at `connection`, keeping the rest of its settings.
async fn set_password(
    bus: &DBusConnection,
    connection: &str,
    security: Security,
    password: &str,
) -> Result<(), String> {
    let message = |err: glib::Error| err.message().to_owned();
    let reply = dbus::call(bus, SERVICE, connection, CONNECTION, "GetSettings", None)
        .await
        .map_err(message)?;
    let settings: Settings = reply
        .child_value(0)
        .get()
        .ok_or_else(|| String::from("NetworkManager's settings for it couldn't be read."))?;
    let settings = with_password(settings, security, password)?;
    dbus::call(
        bus,
        SERVICE,
        connection,
        CONNECTION,
        "Update",
        Some(dbus::args([settings.to_variant()])),
    )
    .await
    .map_err(message)?;
    Ok(())
}

/// `ActivateConnection`'s arguments, `(ooo)`: the saved `connection` on `device`, on whichever
/// access point it names. `None` if a path isn't one.
fn activate_args(connection: &str, device: &str) -> Option<Variant> {
    Some(dbus::args([
        dbus::object(connection)?,
        dbus::object(device)?,
        dbus::object("/")?,
    ]))
}

/// `AddAndActivateConnection`'s arguments, `(a{sa{sv}}oo)`: the new connection's `settings` on
/// `device`, on whichever access point they name. `None` if the device's path isn't one.
fn add_and_activate_args(settings: Variant, device: &str) -> Option<Variant> {
    Some(dbus::args([
        settings,
        dbus::object(device)?,
        dbus::object("/")?,
    ]))
}

/// `RequestScan`'s arguments, `(a{sv})`, with no options.
fn scan_args() -> Variant {
    dbus::args([VariantDict::new(None).end()])
}

/// A connection's settings, `a{sa{sv}}`: sections by name, each its keys and values.
type Settings = HashMap<String, HashMap<String, Variant>>;

/// The section of settings that secures a network of `security` with `password`, if it has one,
/// or what's wrong.
fn security_section(
    security: Security,
    password: Option<&str>,
) -> Result<Option<HashMap<String, Variant>>, String> {
    let section = |pairs: Vec<(&str, Variant)>| {
        let section: HashMap<String, Variant> = pairs
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect();
        Ok(Some(section))
    };
    let needs_password = || String::from("It needs a password.");
    match security {
        Security::Open => Ok(None),
        Security::Owe => section(vec![("key-mgmt", "owe".to_variant())]),
        Security::Psk | Security::Sae => {
            let password = password.ok_or_else(needs_password)?;
            let key_mgmt = if security == Security::Sae {
                "sae"
            } else {
                "wpa-psk"
            };
            section(vec![
                ("key-mgmt", key_mgmt.to_variant()),
                ("psk", password.to_variant()),
            ])
        }
        Security::Wep => {
            let password = password.ok_or_else(needs_password)?;
            section(vec![
                ("key-mgmt", "none".to_variant()),
                ("wep-key0", password.to_variant()),
                ("wep-key-type", wep_key_type(password).to_variant()),
            ])
        }
        Security::Enterprise => Err(String::from(
            "It signs in with a username, which the shell can't ask for yet. Join it with \
             nmcli or another network app.",
        )),
    }
}

/// `NM_WEP_KEY_TYPE_KEY` for a WEP key as it's stored, 5 or 13 characters or 10 or 26 hex
/// digits, and `NM_WEP_KEY_TYPE_PASSPHRASE` for anything else.
fn wep_key_type(password: &str) -> u32 {
    let hex = password.chars().all(|c| c.is_ascii_hexdigit());
    match password.len() {
        5 | 13 => 1,
        10 | 26 if hex => 1,
        _ => 2,
    }
}

/// The settings of a connection for the network `ssid`, secured as `security` with `password`,
/// or what's wrong.
fn new_connection(
    ssid: &str,
    security: Security,
    password: Option<&str>,
) -> Result<Variant, String> {
    let section = |pairs: Vec<(&str, Variant)>| -> HashMap<String, Variant> {
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect()
    };
    let mut settings: Settings = HashMap::new();
    settings.insert(
        String::from("connection"),
        section(vec![
            ("id", ssid.to_variant()),
            ("type", "802-11-wireless".to_variant()),
        ]),
    );
    settings.insert(
        String::from("802-11-wireless"),
        section(vec![("ssid", ssid.as_bytes().to_vec().to_variant())]),
    );
    if let Some(security) = security_section(security, password)? {
        settings.insert(String::from("802-11-wireless-security"), security);
    }
    Ok(settings.to_variant())
}

/// A saved connection's `settings` with `password` in place of the one it had, by how it's
/// saved as secured, or as `security` if it was saved open.
fn with_password(
    mut settings: Settings,
    security: Security,
    password: &str,
) -> Result<Settings, String> {
    let saved = settings.get_mut("802-11-wireless-security");
    let key_mgmt = saved
        .as_ref()
        .and_then(|section| section.get("key-mgmt"))
        .and_then(|value| value.get::<String>());
    match (saved, key_mgmt.as_deref()) {
        (Some(section), Some("wpa-psk" | "sae")) => {
            section.insert(String::from("psk"), password.to_variant());
        }
        (Some(section), Some("none")) => {
            section.insert(String::from("wep-key0"), password.to_variant());
            section.insert(
                String::from("wep-key-type"),
                wep_key_type(password).to_variant(),
            );
        }
        (Some(_), _) => {
            return Err(String::from(
                "Its password can't be changed here. Change it with nmcli or another network app.",
            ));
        }
        (None, _) => {
            let security = if security.has_password() {
                security
            } else {
                Security::Psk
            };
            if let Some(section) = security_section(security, Some(password))? {
                settings.insert(String::from("802-11-wireless-security"), section);
            }
        }
    }
    Ok(settings)
}

/// Reads Wi-Fi's state, the device's path, the saved connections and how the networks around
/// are secured.
async fn read(bus: &DBusConnection) -> Read {
    let mut read = Read {
        state: State::default(),
        device: None,
        known: HashMap::new(),
        security: HashMap::new(),
    };
    let Ok(manager) = dbus::properties(bus, SERVICE, MANAGER_PATH, MANAGER).await else {
        return read;
    };
    let state = &mut read.state;
    state.enabled = dbus::lookup::<bool>(&manager, "WirelessEnabled").unwrap_or(false);
    let devices: Vec<String> = dbus::lookup::<Vec<glib::variant::ObjectPath>>(&manager, "Devices")
        .unwrap_or_default()
        .into_iter()
        .map(|path| path.to_string())
        .collect();
    let mut device = None;
    for path in devices {
        let kind = dbus::property(bus, SERVICE, &path, DEVICE, "DeviceType").await;
        if kind.ok().and_then(|v| v.get::<u32>()) == Some(WIFI) {
            device = Some(path);
            break;
        }
    }
    read.known = known(bus).await;
    let Some(device) = device else {
        return read;
    };
    read.device = Some(device.clone());
    let state = &mut read.state;
    state.available = true;
    state.device_state = dbus::property(bus, SERVICE, &device, DEVICE, "State")
        .await
        .ok()
        .and_then(|v| v.get::<u32>())
        .unwrap_or(0);
    let Ok(wireless) = dbus::properties(bus, SERVICE, &device, WIRELESS).await else {
        return read;
    };
    let active_path = dbus::lookup::<glib::variant::ObjectPath>(&wireless, "ActiveAccessPoint")
        .map(|path| path.to_string());
    let points: Vec<String> =
        dbus::lookup::<Vec<glib::variant::ObjectPath>>(&wireless, "AccessPoints")
            .unwrap_or_default()
            .into_iter()
            .map(|path| path.to_string())
            .collect();
    let mut seen = Vec::new();
    for path in points {
        let Ok(point) = dbus::properties(bus, SERVICE, &path, ACCESS_POINT).await else {
            continue;
        };
        let Some(ssid) = dbus::lookup::<Vec<u8>>(&point, "Ssid").and_then(|s| ssid(&s)) else {
            // A hidden network has no name to show.
            continue;
        };
        let flags = |key| dbus::lookup::<u32>(&point, key).unwrap_or(0);
        seen.push(Network {
            known: read.known.contains_key(&ssid),
            active: active_path.as_deref() == Some(path.as_str()),
            ssid,
            strength: dbus::lookup::<u8>(&point, "Strength").unwrap_or(0),
            security: Security::from_flags(flags("Flags"), flags("WpaFlags"), flags("RsnFlags")),
        });
    }
    let shown = networks(seen.clone());
    // Every network's, the ones past those shown too, as its strongest access point has it.
    for network in networks_by_name(seen) {
        read.security.insert(network.ssid, network.security);
    }
    read.state.networks = shown;
    read
}

/// One network for each name: the strongest of its access points, in use if any is.
fn networks_by_name(seen: Vec<Network>) -> Vec<Network> {
    let mut by_name: Vec<Network> = Vec::new();
    for network in seen {
        match by_name.iter_mut().find(|n| n.ssid == network.ssid) {
            Some(kept) => {
                kept.active |= network.active;
                if network.strength > kept.strength {
                    kept.strength = network.strength;
                    kept.security = network.security;
                }
            }
            None => by_name.push(network),
        }
    }
    by_name
}

/// The networks to show: one for each name, the strongest of its access points, the one in use
/// first, then the saved ones, then the strongest.
fn networks(seen: Vec<Network>) -> Vec<Network> {
    let mut by_name = networks_by_name(seen);
    by_name.sort_by(|a, b| {
        b.active
            .cmp(&a.active)
            .then(b.known.cmp(&a.known))
            .then(b.strength.cmp(&a.strength))
            .then(a.ssid.cmp(&b.ssid))
    });
    by_name.truncate(NETWORKS);
    by_name
}

/// The saved Wi-Fi connections, by the SSID they're for.
async fn known(bus: &DBusConnection) -> HashMap<String, String> {
    let mut known = HashMap::new();
    let Ok(reply) = dbus::call(
        bus,
        SERVICE,
        SETTINGS_PATH,
        SETTINGS,
        "ListConnections",
        None,
    )
    .await
    else {
        return known;
    };
    let paths: Vec<glib::variant::ObjectPath> = reply.child_value(0).get().unwrap_or_default();
    for path in paths {
        let Ok(reply) =
            dbus::call(bus, SERVICE, path.as_str(), CONNECTION, "GetSettings", None).await
        else {
            continue;
        };
        let ssid = section(&reply.child_value(0), "802-11-wireless")
            .and_then(|wireless| dbus::lookup::<Vec<u8>>(&wireless, "ssid"))
            .and_then(|bytes| ssid_from(&bytes));
        if let Some(ssid) = ssid {
            known.insert(ssid, path.to_string());
        }
    }
    known
}

fn ssid(bytes: &[u8]) -> Option<String> {
    ssid_from(bytes)
}

/// The section `name` of a connection's settings, `a{sa{sv}}`.
fn section(settings: &Variant, name: &str) -> Option<VariantDict> {
    settings
        .iter()
        .find(|entry| entry.child_value(0).str() == Some(name))
        .map(|entry| VariantDict::new(Some(&entry.child_value(1))))
}

/// A Wi-Fi network's name, which is bytes that are almost always UTF-8.
fn ssid_from(bytes: &[u8]) -> Option<String> {
    let name = String::from_utf8_lossy(bytes);
    let name = name.trim_end_matches('\0');
    (!name.is_empty()).then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn network(ssid: &str, strength: u8, known: bool, active: bool) -> Network {
        Network {
            ssid: ssid.to_owned(),
            strength,
            security: Security::Psk,
            known,
            active,
        }
    }

    fn security(settings: &Variant) -> Option<VariantDict> {
        section(settings, "802-11-wireless-security")
    }

    #[test]
    fn networks_are_one_per_name_in_use_then_saved_then_strongest() {
        let shown = networks(vec![
            network("cafe", 40, false, false),
            network("home", 30, true, false),
            network("cafe", 80, false, false),
            network("office", 90, false, false),
            network("phone", 20, false, true),
        ]);
        let names: Vec<&str> = shown.iter().map(|n| n.ssid.as_str()).collect();
        assert_eq!(names, ["phone", "home", "office", "cafe"]);
        assert_eq!(shown[3].strength, 80);
    }

    #[test]
    fn a_new_networks_connection_has_its_password_only_when_it_has_one() {
        let open = new_connection("cafe", Security::Open, None).unwrap();
        assert!(section(&open, "802-11-wireless-security").is_none());
        let secure = new_connection("home", Security::Psk, Some("hunter22")).unwrap();
        let security = section(&secure, "802-11-wireless-security").unwrap();
        assert_eq!(
            dbus::lookup::<String>(&security, "psk").as_deref(),
            Some("hunter22")
        );
        let wireless = section(&secure, "802-11-wireless").unwrap();
        assert_eq!(dbus::lookup::<Vec<u8>>(&wireless, "ssid").unwrap(), b"home");
    }

    #[test]
    fn a_saved_connection_is_activated_by_three_object_paths() {
        let args = activate_args(
            "/org/freedesktop/NetworkManager/Settings/4",
            "/org/freedesktop/NetworkManager/Devices/3",
        )
        .unwrap();
        assert_eq!(args.type_().as_str(), "(ooo)");
    }

    #[test]
    fn a_new_connection_is_added_with_its_settings_and_two_object_paths() {
        let args = add_and_activate_args(
            new_connection("cafe", Security::Psk, Some("hunter22")).unwrap(),
            "/org/freedesktop/NetworkManager/Devices/3",
        )
        .unwrap();
        assert_eq!(args.type_().as_str(), "(a{sa{sv}}oo)");
    }

    /// A service with a Wi-Fi device and no bus, and what it tells the shell.
    fn service() -> (Rc<WifiService>, Rc<RefCell<Vec<Value>>>) {
        let said = Rc::new(RefCell::new(Vec::new()));
        let heard = said.clone();
        let service = Rc::new(WifiService {
            watch: RefCell::default(),
            bus: RefCell::default(),
            subscriptions: RefCell::default(),
            device: RefCell::new(Some(String::from(
                "/org/freedesktop/NetworkManager/Devices/3",
            ))),
            known: RefCell::default(),
            security: RefCell::default(),
            joining: RefCell::default(),
            next_join: Cell::default(),
            failed_unanswered: RefCell::default(),
            soon: dbus::Soon::default(),
            generation: Cell::default(),
            state: RefCell::default(),
            on_change: Box::new(move |value| heard.borrow_mut().push(value.clone())),
        });
        (service, said)
    }

    fn joining(service: &WifiService) -> Option<(String, Option<String>)> {
        let joining = service.joining.borrow();
        joining
            .as_ref()
            .map(|join| (join.ssid.clone(), join.added.clone()))
    }

    fn errors(said: &RefCell<Vec<Value>>) -> Vec<String> {
        said.borrow()
            .iter()
            .filter(|value| value["type"] == "wifi-error")
            .map(|value| value["ssid"].as_str().unwrap_or_default().to_owned())
            .collect()
    }

    #[test]
    fn a_slow_answer_to_an_earlier_join_leaves_the_later_one_alone() {
        let (service, said) = service();
        service.join(String::from("A"), Some(String::from("hunter22")));
        service.join(String::from("B"), Some(String::from("hunter22")));

        // A's connection isn't taken for B's, so B failing won't remove A's.
        assert_eq!(
            service.answered(0, "A", Ok(Some(String::from("/conn/A")))),
            None
        );
        assert_eq!(joining(&service), Some((String::from("B"), None)));

        // Nor does A failing late end B.
        service.answered(0, "A", Err(String::from("no")));
        assert_eq!(joining(&service), Some((String::from("B"), None)));
        assert!(errors(&said).is_empty());

        service.answered(1, "B", Ok(Some(String::from("/conn/B"))));
        assert_eq!(
            joining(&service),
            Some((String::from("B"), Some(String::from("/conn/B"))))
        );
    }

    #[test]
    fn a_connection_made_for_a_join_that_already_failed_is_removed() {
        let (service, said) = service();
        service.join(String::from("A"), Some(String::from("hunter22")));
        let failed = State {
            available: true,
            enabled: true,
            device_state: FAILED,
            networks: Vec::new(),
        };
        service.follow_join(&failed);
        assert_eq!(joining(&service), None);
        assert_eq!(errors(&said), ["A"]);
        assert_eq!(
            service.answered(0, "A", Ok(Some(String::from("/conn/A")))),
            Some(String::from("/conn/A"))
        );
        assert!(service.failed_unanswered.borrow().is_empty());
    }

    #[test]
    fn a_device_failed_from_before_doesnt_fail_a_new_join_at_once() {
        let (service, said) = service();
        let failed = State {
            available: true,
            enabled: true,
            device_state: FAILED,
            networks: Vec::new(),
        };
        *service.state.borrow_mut() = failed.clone();
        service.join(String::from("A"), None);
        service.follow_join(&failed);
        assert_eq!(joining(&service), Some((String::from("A"), None)));

        // Once it's seen joining, failing again is this join's.
        service.follow_join(&State {
            device_state: PREPARE,
            ..failed.clone()
        });
        service.follow_join(&failed);
        assert_eq!(joining(&service), None);
        assert_eq!(errors(&said), ["A"]);
    }

    #[test]
    fn a_scan_asks_with_its_options_as_a_dict() {
        assert_eq!(scan_args().type_().as_str(), "(a{sv})");
    }

    #[test]
    fn a_path_that_isnt_one_is_refused_rather_than_taken_for_any_device() {
        assert!(
            activate_args("/org/freedesktop/NetworkManager/Settings/4", "not a path").is_none()
        );
        assert!(
            add_and_activate_args(new_connection("cafe", Security::Open, None).unwrap(), "")
                .is_none()
        );
    }

    #[test]
    fn security_comes_from_the_access_points_flags() {
        assert_eq!(Security::from_flags(0, 0, 0), Security::Open);
        assert_eq!(Security::from_flags(PRIVACY, 0, 0), Security::Wep);
        assert_eq!(
            Security::from_flags(PRIVACY, 0, KEY_MGMT_PSK | 0x8),
            Security::Psk
        );
        // WPA3's transition mode takes WPA2's password too.
        assert_eq!(
            Security::from_flags(PRIVACY, 0, KEY_MGMT_PSK | KEY_MGMT_SAE),
            Security::Psk
        );
        assert_eq!(
            Security::from_flags(PRIVACY, 0, KEY_MGMT_SAE),
            Security::Sae
        );
        assert_eq!(
            Security::from_flags(PRIVACY, 0, KEY_MGMT_802_1X),
            Security::Enterprise
        );
        assert_eq!(
            Security::from_flags(PRIVACY, 0, KEY_MGMT_OWE),
            Security::Owe
        );
    }

    #[test]
    fn each_kind_of_network_gets_its_own_key_management() {
        let key_mgmt = |kind, password| {
            let settings = new_connection("net", kind, password).unwrap();
            security(&settings).and_then(|section| dbus::lookup::<String>(&section, "key-mgmt"))
        };
        assert_eq!(
            key_mgmt(Security::Psk, Some("hunter22")).as_deref(),
            Some("wpa-psk")
        );
        assert_eq!(
            key_mgmt(Security::Sae, Some("hunter22")).as_deref(),
            Some("sae")
        );
        assert_eq!(
            key_mgmt(Security::Wep, Some("abcde")).as_deref(),
            Some("none")
        );
        assert_eq!(key_mgmt(Security::Owe, None).as_deref(), Some("owe"));
        assert_eq!(key_mgmt(Security::Open, None), None);

        let wep = new_connection("net", Security::Wep, Some("a long passphrase")).unwrap();
        let wep = security(&wep).unwrap();
        assert_eq!(
            dbus::lookup::<String>(&wep, "wep-key0").as_deref(),
            Some("a long passphrase")
        );
        assert_eq!(dbus::lookup::<u32>(&wep, "wep-key-type"), Some(2));
        assert_eq!(wep_key_type("0123456789"), 1);

        assert!(new_connection("net", Security::Enterprise, Some("x")).is_err());
        assert!(new_connection("net", Security::Psk, None).is_err());
    }

    #[test]
    fn a_saved_networks_new_password_keeps_the_rest_of_its_settings() {
        let saved: Settings = new_connection("home", Security::Sae, Some("old password"))
            .unwrap()
            .get()
            .unwrap();
        let updated = with_password(saved, Security::Psk, "new password").unwrap();
        let section = &updated["802-11-wireless-security"];
        // Saved as WPA3, it stays WPA3, whatever the scan says.
        assert_eq!(section["key-mgmt"].get::<String>().as_deref(), Some("sae"));
        assert_eq!(
            section["psk"].get::<String>().as_deref(),
            Some("new password")
        );
        assert_eq!(
            updated["connection"]["id"].get::<String>().as_deref(),
            Some("home")
        );
        assert_eq!(updated.to_variant().type_().as_str(), "a{sa{sv}}");

        let open: Settings = new_connection("cafe", Security::Open, None)
            .unwrap()
            .get()
            .unwrap();
        let secured = with_password(open, Security::Psk, "hunter22").unwrap();
        assert_eq!(
            secured["802-11-wireless-security"]["key-mgmt"]
                .get::<String>()
                .as_deref(),
            Some("wpa-psk")
        );
    }

    #[test]
    fn every_networks_security_is_kept_past_those_shown() {
        let seen: Vec<Network> = (0..NETWORKS + 4)
            .map(|i| network(&format!("net{i}"), i as u8, false, false))
            .collect();
        assert_eq!(networks(seen.clone()).len(), NETWORKS);
        assert_eq!(networks_by_name(seen).len(), NETWORKS + 4);
    }
}
