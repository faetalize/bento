use std::sync::mpsc;
use std::thread;

use accesskit::{
    ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler, Live, Node, NodeId, Role,
    TextPosition, TextSelection, TreeId, TreeInfo, TreeUpdate,
};
use accesskit_unix::Adapter;
use calloop::LoopHandle;

use crate::layout::search::Field;
use crate::layout::workspace::WorkspaceId;
use crate::niri::{KeyboardFocus, Niri, State};

const ID_ROOT: NodeId = NodeId(0);
const ID_ANNOUNCEMENT: NodeId = NodeId(1);
const ID_SCREENSHOT_UI: NodeId = NodeId(2);
const ID_EXIT_CONFIRM_DIALOG: NodeId = NodeId(3);
const ID_OVERVIEW: NodeId = NodeId(4);
const ID_SEARCH: NodeId = NodeId(6);
const ID_SEARCH_TEXT: NodeId = NodeId(7);

pub struct A11y {
    event_loop: LoopHandle<'static, State>,
    focus: NodeId,
    workspace_id: Option<WorkspaceId>,
    /// The text, caret and selection's other end of the search field, as last sent.
    search: Option<(String, usize, usize)>,
    last_announcement: String,
    to_accesskit: Option<mpsc::SyncSender<TreeUpdate>>,
}

enum Msg {
    InitialTree,
    Deactivate,
    Action(ActionRequest),
}

impl A11y {
    pub fn new(event_loop: LoopHandle<'static, State>) -> Self {
        Self {
            event_loop,
            focus: ID_ROOT,
            workspace_id: None,
            search: None,
            last_announcement: String::new(),
            to_accesskit: None,
        }
    }

    pub fn start(&mut self) {
        let (tx, rx) = calloop::channel::channel();
        let (to_accesskit, from_main) = mpsc::sync_channel::<TreeUpdate>(8);

        // The adapter has a tendency to deadlock, so put it on a thread for now...
        let handler = Handler { tx };
        let res = thread::Builder::new()
            .name("AccessKit Adapter".to_owned())
            .spawn(move || {
                let mut adapter = Adapter::new(handler.clone(), handler.clone(), handler);
                while let Ok(tree) = from_main.recv() {
                    let is_focused = tree.focus != ID_ROOT;
                    adapter.update_if_active(move || tree);
                    adapter.update_window_focus_state(is_focused);
                }
            });

        match res {
            Ok(_handle) => {}
            Err(err) => {
                warn!("error spawning the AccessKit adapter thread: {err:?}");
                return;
            }
        }

        self.event_loop
            .insert_source(rx, |e, _, state| match e {
                calloop::channel::Event::Msg(msg) => state.niri.on_a11y_msg(msg),
                calloop::channel::Event::Closed => (),
            })
            .unwrap();

        self.to_accesskit = Some(to_accesskit);
    }

    fn update_tree(&mut self, tree: TreeUpdate) {
        trace!("updating tree: {tree:?}");
        self.focus = tree.focus;

        let Some(tx) = &mut self.to_accesskit else {
            return;
        };
        match tx.try_send(tree) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(_)) => {
                warn!("AccessKit channel is full, it probably deadlocked; disconnecting");
                self.to_accesskit = None;
            }
            Err(mpsc::TrySendError::Disconnected(_)) => {
                warn!("AccessKit channel disconnected");
                self.to_accesskit = None;
            }
        }
    }
}

impl Niri {
    pub fn refresh_a11y(&mut self) {
        if self.a11y.to_accesskit.is_none() {
            return;
        }

        let _span = tracy_client::span!("refresh_a11y");

        let mut announcement = None;
        let ws_id = self.layout.active_workspace().map(|ws| ws.id());
        if let Some(ws_id) = ws_id {
            if self.a11y.workspace_id != Some(ws_id) {
                let (_, idx, ws) = self
                    .layout
                    .workspaces()
                    .find(|(_, _, ws)| ws.id() == ws_id)
                    .unwrap();

                let mut buf = format!("Workspace {}", idx + 1);
                if let Some(name) = ws.name() {
                    buf.push(' ');
                    buf.push_str(name);
                }

                announcement = Some(buf);
            }
        }
        self.a11y.workspace_id = ws_id;

        let focus = self.a11y_focus();

        // What the engine asked to say, like the window its switcher selects.
        if let Some(text) = self.layout.take_engine_announcement() {
            announcement = Some(text);
        }

        let search = self
            .layout
            .search_field()
            .map(|field| (field.text().to_owned(), field.caret(), field.anchor()));
        let update_search = focus == ID_SEARCH && self.a11y.search != search;
        self.a11y.search = search;

        let update_focus = self.a11y.focus != focus;

        if !(announcement.is_some() || update_focus || update_search) {
            return;
        }

        let mut nodes = Vec::new();

        if let Some(mut announcement) = announcement {
            // Work around having to change node value for it to get announced.
            if announcement == self.a11y.last_announcement {
                announcement.push(' ');
            }
            self.a11y.last_announcement = announcement.clone();

            let mut node = Node::new(Role::Label);
            node.set_value(announcement);
            node.set_live(Live::Polite);
            nodes.push((ID_ANNOUNCEMENT, node));
        }

        if update_search {
            nodes.extend(search_nodes(self.layout.search_field()));
        }

        let update = TreeUpdate {
            nodes,
            tree: None,
            tree_id: TreeId::ROOT,
            focus,
        };

        self.a11y.update_tree(update);
    }

    pub fn a11y_announce(&mut self, mut announcement: String) {
        if self.a11y.to_accesskit.is_none() {
            return;
        }

        let _span = tracy_client::span!("a11y_announce");

        // Work around having to change node value for it to get announced.
        if announcement == self.a11y.last_announcement {
            announcement.push(' ');
        }
        self.a11y.last_announcement = announcement.clone();

        let mut node = Node::new(Role::Label);
        node.set_value(announcement);
        node.set_live(Live::Polite);

        let update = TreeUpdate {
            nodes: vec![(ID_ANNOUNCEMENT, node)],
            tree: None,
            tree_id: TreeId::ROOT,
            focus: self.a11y.focus,
        };

        self.a11y.update_tree(update);
    }

    pub fn a11y_announce_config_error(&mut self) {
        if self.a11y.to_accesskit.is_none() {
            return;
        }

        self.a11y_announce(crate::ui::config_error_notification::error_text(false));
    }

    pub fn a11y_announce_hotkey_overlay(&mut self) {
        if self.a11y.to_accesskit.is_none() {
            return;
        }

        self.a11y_announce(self.hotkey_overlay.a11y_text());
    }

    fn a11y_focus(&self) -> NodeId {
        // The search has the keyboard, whatever has the keyboard focus.
        if self.search_takes_keys() {
            return ID_SEARCH;
        }

        match self.keyboard_focus {
            KeyboardFocus::ScreenshotUi => ID_SCREENSHOT_UI,
            KeyboardFocus::ExitConfirmDialog => ID_EXIT_CONFIRM_DIALOG,
            KeyboardFocus::Overview => ID_OVERVIEW,
            _ => ID_ROOT,
        }
    }

    fn on_a11y_msg(&mut self, msg: Msg) {
        match msg {
            Msg::InitialTree => {
                let tree = self.a11y_build_full_tree();
                trace!("sending initial tree: {tree:?}");
                self.a11y.update_tree(tree);
            }
            Msg::Deactivate => {
                trace!("deactivate");
            }
            Msg::Action(request) => {
                trace!("request: {request:?}");
            }
        }
    }

    fn a11y_build_full_tree(&self) -> TreeUpdate {
        let mut node = Node::new(Role::Label);
        node.set_live(Live::Polite);

        let mut screenshot_ui = Node::new(Role::Group);
        screenshot_ui.set_label("Screenshot UI");

        let exit_confirm_dialog = crate::ui::exit_confirm_dialog::a11y_node();

        let mut overview = Node::new(Role::Group);
        overview.set_label("Overview");

        let mut root = Node::new(Role::Window);
        root.set_children(vec![
            ID_ANNOUNCEMENT,
            ID_SCREENSHOT_UI,
            ID_EXIT_CONFIRM_DIALOG,
            ID_OVERVIEW,
            ID_SEARCH,
        ]);

        let tree = TreeInfo {
            root: ID_ROOT,
            toolkit_name: Some(String::from("bento")),
            toolkit_version: None,
        };

        let focus = self.a11y_focus();

        TreeUpdate {
            nodes: vec![
                (ID_ROOT, root),
                (ID_ANNOUNCEMENT, node),
                (ID_SCREENSHOT_UI, screenshot_ui),
                (ID_EXIT_CONFIRM_DIALOG, exit_confirm_dialog),
                (ID_OVERVIEW, overview),
            ]
            .into_iter()
            .chain(search_nodes(self.layout.search_field()))
            .collect(),
            tree: Some(tree),
            tree_id: TreeId::ROOT,
            focus,
        }
    }
}

/// How many bytes each character of a text takes, in the chunks that AccessKit counts in.
fn character_lengths(field: &Field) -> Vec<u8> {
    field
        .cluster_lengths()
        .into_iter()
        .flat_map(|len| {
            let max = usize::from(u8::MAX);
            let full = std::iter::repeat_n(u8::MAX, len / max);
            full.chain(std::iter::once((len % max) as u8).filter(|rest| *rest > 0))
        })
        .collect()
}

/// The search field as a text input with its text, caret and selection, and the text run that
/// AccessKit puts the caret and the selection in. An empty field when no search runs.
fn search_nodes(field: Option<&Field>) -> [(NodeId, Node); 2] {
    let empty = Field::default();
    let field = field.unwrap_or(&empty);

    let mut run = Node::new(Role::TextRun);
    run.set_value(field.text());
    run.set_character_lengths(character_lengths(field));

    let position = |offset| TextPosition {
        node: ID_SEARCH_TEXT,
        character_index: field.cluster_index(offset),
    };

    let mut input = Node::new(Role::SearchInput);
    input.set_label("Search windows");
    input.set_value(field.text());
    input.set_children(vec![ID_SEARCH_TEXT]);
    input.set_text_selection(TextSelection {
        anchor: position(field.anchor()),
        focus: position(field.caret()),
    });

    [(ID_SEARCH, input), (ID_SEARCH_TEXT, run)]
}

#[derive(Clone)]
struct Handler {
    tx: calloop::channel::Sender<Msg>,
}

impl ActivationHandler for Handler {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        let _ = self.tx.send(Msg::InitialTree);
        None
    }
}

impl DeactivationHandler for Handler {
    fn deactivate_accessibility(&mut self) {
        let _ = self.tx.send(Msg::Deactivate);
    }
}

impl ActionHandler for Handler {
    fn do_action(&mut self, request: ActionRequest) {
        let _ = self.tx.send(Msg::Action(request));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::search::Edit;

    fn field(text: &str) -> Field {
        let mut field = Field::default();
        field.apply(&Edit::Insert(text.to_owned()));
        field
    }

    #[test]
    fn characters_are_counted_in_bytes() {
        assert_eq!(character_lengths(&field("a\u{e9}🇫🇷")), [1, 2, 8]);
    }

    #[test]
    fn a_character_too_long_for_a_byte_is_split() {
        // A letter with 150 combining accents is one character of 301 bytes.
        let text = format!("a{}", "\u{301}".repeat(150));
        let lengths = character_lengths(&field(&text));
        assert_eq!(lengths, [255, 46]);
        assert_eq!(
            lengths.iter().map(|len| usize::from(*len)).sum::<usize>(),
            301
        );
    }

    #[test]
    fn the_selection_is_in_characters_not_bytes() {
        let mut field = field("a\u{e9}b");
        field.apply(&Edit::Left { select: true });

        let [(id, input), (run_id, run)] = search_nodes(Some(&field));
        assert_eq!((id, run_id), (ID_SEARCH, ID_SEARCH_TEXT));
        assert_eq!(input.value(), Some("a\u{e9}b"));
        assert_eq!(run.value(), Some("a\u{e9}b"));
        let selection = input.text_selection().unwrap();
        assert_eq!(selection.anchor.character_index, 3);
        assert_eq!(selection.focus.character_index, 2);
        assert_eq!(selection.focus.node, ID_SEARCH_TEXT);
    }
}
