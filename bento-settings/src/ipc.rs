//! Questions for the running compositor.

use bento_ipc::socket::Socket;
use bento_ipc::{Get, Request, Response};
use niri_ipc::LayoutEngine;

fn request(request: Request) -> Result<Response, String> {
    let mut socket = Socket::connect().map_err(|err| format!("Couldn't reach bento: {err}"))?;
    match socket.send(&request) {
        Ok(reply) => reply,
        Err(err) => Err(format!("Couldn't talk to bento: {err}")),
    }
}

pub fn layout_engine() -> Result<LayoutEngine, String> {
    match request(Request::Get { what: Get::Engine })? {
        Response::Engine(engine) => Ok(engine),
        _ => Err(String::from("bento sent an unexpected reply")),
    }
}

pub fn version() -> Result<String, String> {
    match request(Request::Get { what: Get::Version })? {
        Response::Version(version) => Ok(version),
        _ => Err(String::from("bento sent an unexpected reply")),
    }
}

pub fn monitors() -> Result<Vec<bento_ipc::Monitor>, String> {
    match request(Request::Get {
        what: Get::Monitors,
    })? {
        Response::Monitors(monitors) => Ok(monitors),
        _ => Err(String::from("bento sent an unexpected reply")),
    }
}

pub fn shell() -> Result<bento_ipc::Shell, String> {
    match request(Request::Get { what: Get::Shell })? {
        Response::Shell(shell) => Ok(shell),
        _ => Err(String::from("bento sent an unexpected reply")),
    }
}

pub fn workspaces() -> Result<Vec<bento_ipc::Workspace>, String> {
    match request(Request::Get {
        what: Get::Workspaces,
    })? {
        Response::Workspaces(workspaces) => Ok(workspaces),
        _ => Err(String::from("bento sent an unexpected reply")),
    }
}

/// Names the workspace `id`, the running one, as the `set-workspace-name` action does.
pub fn name_workspace(id: u64, name: &str) -> Result<(), String> {
    let action = Request::Action {
        name: String::from("set-workspace-name"),
        args: vec![serde_json::Value::String(name.to_owned())],
        properties: serde_json::Map::new(),
        window: None,
        workspace: Some(id),
    };
    match request(action)? {
        Response::Error(err) => Err(err),
        _ => Ok(()),
    }
}

/// Runs one of bento's actions, like `quit`, which asks before logging out.
pub fn action(name: &str) -> Result<(), String> {
    let action = Request::Action {
        name: name.to_owned(),
        args: Vec::new(),
        properties: serde_json::Map::new(),
        window: None,
        workspace: None,
    };
    match request(action)? {
        Response::Error(err) => Err(err),
        _ => Ok(()),
    }
}
