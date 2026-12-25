//! Which programs take what PipeWire's video nodes give, as its graph says: what's behind a
//! screencast, and what uses a camera that's PipeWire's.
//!
//! The graph is read with `pw-dump --monitor`, which comes with PipeWire and prints what's there as
//! a JSON array, then an array of each change. Without it, or on PulseAudio itself, nothing is
//! known of it.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::{Rc, Weak};
use std::time::Duration;

use gio::prelude::*;
use serde_json::Value;

/// How long to wait before watching again after `pw-dump` ended, as when PipeWire restarts.
const RETRY: Duration = Duration::from_secs(2);

/// A program connected to PipeWire.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Client {
    pub name: Option<String>,
    /// Its process, as the kernel says it. For a program the portal connected, that's the
    /// portal's, so there's none.
    pub pid: Option<i32>,
    /// The process it says it is, which in a sandbox isn't its number outside.
    pub said_pid: Option<i32>,
    /// The program it says it is.
    pub binary: Option<String>,
    /// The app the portal connected it for, when it could tell.
    pub app_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Node {
    client: Option<u32>,
    name: String,
    /// Whether it's a camera.
    camera: bool,
    running: bool,
}

/// A program taking what a camera gives.
#[derive(Debug, Clone, PartialEq)]
pub struct CameraUser {
    /// The camera's name.
    pub camera: String,
    /// The program's node, which takes it.
    pub node: u32,
    pub client: Client,
}

/// The nodes, the programs they're of, and the links between them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Graph {
    nodes: BTreeMap<u32, Node>,
    clients: BTreeMap<u32, Client>,
    /// From the node that gives to the one that takes.
    links: BTreeMap<u32, (u32, u32)>,
}

impl Graph {
    /// The programs that take what the node `node` gives, each with its own node.
    pub fn takers(&self, node: u32) -> Vec<(u32, Client)> {
        self.linked(node)
            .into_iter()
            .map(|taker| (taker, self.client_of(taker)))
            .collect()
    }

    /// The program the node `node` is of.
    pub fn client_of(&self, node: u32) -> Client {
        self.nodes
            .get(&node)
            .and_then(|node| self.clients.get(&node.client?))
            .cloned()
            .unwrap_or_default()
    }

    /// The programs that take what the cameras give, now rather than paused.
    pub fn camera_users(&self) -> Vec<CameraUser> {
        let cameras = self.nodes.iter().filter(|(_, node)| node.camera);
        cameras
            .flat_map(|(&id, camera)| {
                let takers = self.linked(id).into_iter();
                takers
                    .filter(|taker| self.nodes.get(taker).is_some_and(|node| node.running))
                    .map(|taker| CameraUser {
                        camera: camera.name.clone(),
                        node: taker,
                        client: self.client_of(taker),
                    })
            })
            .collect()
    }

    fn linked(&self, node: u32) -> BTreeSet<u32> {
        let links = self.links.values();
        links
            .filter(|(from, _)| *from == node)
            .map(|(_, to)| *to)
            .collect()
    }

    /// Takes in what `pw-dump` said of one array. Gives whether it changed anything.
    fn apply(&mut self, objects: &[Value]) -> bool {
        let before = self.clone();
        for object in objects {
            let Some(id) = object["id"].as_u64().and_then(|id| u32::try_from(id).ok()) else {
                continue;
            };
            let info = &object["info"];
            // Gone, or of a kind that has none.
            if info.is_null() {
                self.nodes.remove(&id);
                self.clients.remove(&id);
                self.links.remove(&id);
                continue;
            }
            let number = |value: &Value| value.as_u64().and_then(|n| u32::try_from(n).ok());
            let props = &info["props"];
            let text = |key: &str| {
                let text = props[key].as_str().filter(|text| !text.is_empty());
                text.map(str::to_owned)
            };
            let pid = |key: &str| props[key].as_i64().and_then(|pid| i32::try_from(pid).ok());
            match object["type"].as_str().unwrap_or_default() {
                "PipeWire:Interface:Node" => {
                    let source = text("media.class").as_deref() == Some("Video/Source");
                    let role = text("media.role").as_deref() == Some("Camera");
                    let api = matches!(text("device.api").as_deref(), Some("v4l2" | "libcamera"));
                    let node = Node {
                        client: number(&props["client.id"]),
                        name: text("node.description")
                            .or_else(|| text("node.name"))
                            .map(|name| camera_name(&name))
                            .unwrap_or_default(),
                        camera: source && (role || api),
                        running: info["state"] == "running",
                    };
                    self.nodes.insert(id, node);
                }
                "PipeWire:Interface:Client" => {
                    let portal = props["pipewire.access.portal.is_portal"]
                        .as_bool()
                        .unwrap_or(false)
                        || !props["pipewire.access.portal.app_id"].is_null();
                    let client = Client {
                        name: text("application.name"),
                        pid: pid("pipewire.sec.pid").filter(|_| !portal),
                        said_pid: pid("application.process.id"),
                        binary: text("application.process.binary"),
                        app_id: text("pipewire.access.portal.app_id"),
                    };
                    self.clients.insert(id, client);
                }
                "PipeWire:Interface:Link" => {
                    let ends = number(&info["output-node-id"]).zip(number(&info["input-node-id"]));
                    if let Some(ends) = ends {
                        self.links.insert(id, ends);
                    }
                }
                _ => (),
            }
        }
        *self != before
    }
}

/// A camera's name without the way it's read, like "Integrated Camera (V4L2)".
fn camera_name(name: &str) -> String {
    ["(V4L2)", "(libcamera)"]
        .iter()
        .find_map(|api| name.strip_suffix(api))
        .unwrap_or(name)
        .trim()
        .to_owned()
}

/// Puts the lines `pw-dump` prints together into its arrays: each starts and ends on a line of its
/// own.
#[derive(Default)]
struct Arrays {
    text: String,
}

impl Arrays {
    fn line(&mut self, line: &str) -> Option<Vec<Value>> {
        self.text.push_str(line);
        self.text.push('\n');
        // An empty array is on one line.
        if line != "]" && line.trim() != "[]" {
            return None;
        }
        let text = std::mem::take(&mut self.text);
        serde_json::from_str(&text).ok()
    }
}

/// Watches the graph with `pw-dump --monitor`, starting it again when it ends.
pub struct GraphWatch {
    graph: RefCell<Graph>,
    /// Whether the graph is known.
    available: Cell<bool>,
    process: RefCell<Option<gio::Subprocess>>,
    on_change: Box<dyn Fn()>,
}

impl GraphWatch {
    pub fn start(on_change: impl Fn() + 'static) -> Rc<Self> {
        let this = Rc::new(Self {
            graph: RefCell::default(),
            available: Cell::new(false),
            process: RefCell::default(),
            on_change: Box::new(on_change),
        });
        this.watch();
        this
    }

    pub fn graph(&self) -> std::cell::Ref<'_, Graph> {
        self.graph.borrow()
    }

    /// Takes the node `node` out of the graph, which ends the stream of the program it's of, but
    /// not the program.
    pub fn destroy(&self, node: u32) {
        let node = node.to_string();
        let args = ["pw-cli", "destroy", node.as_str()].map(std::ffi::OsStr::new);
        let flags = gio::SubprocessFlags::STDOUT_SILENCE | gio::SubprocessFlags::STDERR_SILENCE;
        if let Ok(process) = gio::Subprocess::newv(&args, flags) {
            process.wait_async(gio::Cancellable::NONE, |_| ());
        }
    }

    fn watch(self: &Rc<Self>) {
        let args = ["pw-dump", "--monitor"].map(std::ffi::OsStr::new);
        let flags = gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE;
        let launcher = gio::SubprocessLauncher::new(flags);
        // It ends with this program, even killed, rather than watching on for nobody.
        launcher.set_child_setup(|| unsafe {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
        });
        let process = match launcher.spawn(&args) {
            Ok(process) => process,
            // Without pw-dump there's nothing to watch, now or later.
            Err(_) => return,
        };
        let Some(stdout) = process.stdout_pipe() else {
            return;
        };
        *self.process.borrow_mut() = Some(process);
        let lines = gio::DataInputStream::new(&stdout);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let mut arrays = Arrays::default();
            loop {
                let line = lines.read_line_utf8_future(glib::Priority::DEFAULT).await;
                let Some(this) = weak.upgrade() else { return };
                let Ok(Some(line)) = line else { break };
                let Some(objects) = arrays.line(&line) else {
                    continue;
                };
                let first = !this.available.replace(true);
                if this.graph.borrow_mut().apply(&objects) || first {
                    (this.on_change)();
                }
            }
            let Some(this) = weak.upgrade() else { return };
            this.ended();
        });
    }

    /// `pw-dump` ended: what it said is stale, and it's watched again in a moment.
    fn ended(self: &Rc<Self>) {
        self.process.borrow_mut().take();
        let was = self.available.replace(false);
        *self.graph.borrow_mut() = Graph::default();
        if was {
            (self.on_change)();
        }
        let weak: Weak<Self> = Rc::downgrade(self);
        glib::timeout_add_local_once(RETRY, move || {
            if let Some(this) = weak.upgrade() {
                this.watch();
            }
        });
    }
}

impl Drop for GraphWatch {
    fn drop(&mut self) {
        if let Some(process) = self.process.borrow_mut().take() {
            process.force_exit();
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn node(id: u32, client: u32, state: &str, props: Value) -> Value {
        let mut props = props;
        props["client.id"] = json!(client);
        json!({
            "id": id, "type": "PipeWire:Interface:Node", "info": { "state": state, "props": props },
        })
    }

    fn client(id: u32, props: Value) -> Value {
        json!({ "id": id, "type": "PipeWire:Interface:Client", "info": { "props": props } })
    }

    fn link(id: u32, from: u32, to: u32) -> Value {
        json!({
            "id": id, "type": "PipeWire:Interface:Link",
            "info": { "output-node-id": from, "input-node-id": to },
        })
    }

    #[test]
    fn an_app_uses_a_camera_while_its_node_runs_and_is_linked() {
        let mut graph = Graph::default();
        let camera = json!({
            "media.class": "Video/Source", "device.api": "v4l2",
            "node.description": "Lumen Webcam (V4L2)",
        });
        // A taker's class can be unknown: only the link says what it is.
        let taker = json!({ "media.class": "Stream/Input/Unknown", "node.name": "hearth" });
        assert!(graph.apply(&[
            client(
                31,
                json!({ "application.name": "Hearth", "pipewire.sec.pid": 400 })
            ),
            node(32, 30, "running", camera),
            node(35, 31, "running", taker.clone()),
        ]));
        assert!(graph.camera_users().is_empty(), "it isn't linked yet");
        graph.apply(&[link(38, 32, 35)]);
        let users = graph.camera_users();
        assert_eq!(users.len(), 1);
        assert_eq!(users[0].camera, "Lumen Webcam");
        assert_eq!(users[0].node, 35);
        assert_eq!(users[0].client.pid, Some(400));

        graph.apply(&[node(35, 31, "idle", taker.clone())]);
        assert!(graph.camera_users().is_empty(), "paused");
        graph.apply(&[node(35, 31, "running", taker)]);
        assert_eq!(graph.camera_users().len(), 1);
        // Gone, as `pw-dump` says it.
        assert!(graph.apply(&[json!({ "id": 38, "info": null })]));
        assert!(graph.camera_users().is_empty());
    }

    #[test]
    fn a_screencast_isnt_a_camera_but_has_its_takers() {
        let mut graph = Graph::default();
        graph.apply(&[
            node(
                50,
                1,
                "running",
                json!({ "media.class": "Stream/Output/Video" }),
            ),
            node(60, 2, "running", json!({})),
            // Two links to one node, one for each port, are one taker.
            link(70, 50, 60),
            link(71, 50, 60),
            // Connected through the portal: the process is the portal's, and the app is said.
            client(
                2,
                json!({
                    "pipewire.sec.pid": 9, "application.process.id": 3,
                    "pipewire.access.portal.app_id": "org.example.Comet",
                }),
            ),
        ]);
        assert!(graph.camera_users().is_empty());
        let takers = graph.takers(50);
        assert_eq!(takers.len(), 1);
        let (node, client) = &takers[0];
        assert_eq!((*node, client.pid, client.said_pid), (60, None, Some(3)));
        assert_eq!(client.app_id.as_deref(), Some("org.example.Comet"));
    }

    #[test]
    fn arrays_are_put_together_from_lines() {
        let mut arrays = Arrays::default();
        assert!(arrays.line("[").is_none());
        assert!(arrays.line("  { \"id\": 1, \"info\": null }").is_none());
        assert_eq!(arrays.line("]").unwrap().len(), 1);
        assert_eq!(arrays.line("[]").unwrap().len(), 0);
        arrays.line("[");
        assert_eq!(arrays.line("]").unwrap().len(), 0, "nothing is left over");
    }
}
