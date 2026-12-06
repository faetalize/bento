//! The shell's settings and actions: what its modules and the shell itself declare in their
//! `meta`, as engines do. The user sets the settings, and binds the actions, in the shell's file,
//! a block for each by its name: bento's own shells share `~/.config/bento/shell.kdl`, and a shell
//! file's is the one the config names next to it.
//!
//! Settings are declared as engines' are, and are checked and converted the same way. A module
//! reads its settings as they are, and gets them again when the file changes, without the shell
//! loading again. A module can write its own, as when an app is pinned. Settings that nothing
//! declares stay in the file: bento says so rather than failing, so that switching shells loses
//! nothing.
//!
//! An action can say the key it's bound to by default. The binds are bento's while the module
//! runs: they take keys over from the main config, as an engine's file does, and a bind of the
//! action's own in its block replaces its default. A bind in the file for an action the running
//! shell doesn't declare, like another shell's, takes no key: bento says so as it reads the file,
//! and it stays there.
//!
//! The file is edited as it is on disk; while it has an error, nothing is written to it.

use std::path::PathBuf;
use std::time::SystemTime;

use anyhow::{anyhow, bail, Context as _};
use niri_config::binds::{Bind, Key};
use niri_config::edit::{option_properties, option_values, pin_children, Child, Document, Value};
use niri_config::{bind_set, EngineSettings, ShellSettings};
use niri_ipc::{LayoutEngineAction, LayoutEngineOption, LayoutEngineOptionValue};

use crate::layout::tiling::engine::{
    ipc_settings, is_native_action, parse_actions, resolve_settings, warn_unknown_page,
    SettingMeta, ValueType,
};

/// The settings file, and what the running shell declares.
#[derive(Debug, Default)]
pub struct Settings {
    /// The file, or none: in tests, which keep the settings in memory alone, and for a shell file
    /// the config names no file for, which runs on its defaults.
    path: Option<PathBuf>,
    /// When the file last changed, as it was read.
    mtime: Option<SystemTime>,
    /// The file's text as it was last read, which may have an error.
    text: String,
    /// The settings the file sets.
    file: ShellSettings,
    /// Why the file can't be read, while it can't.
    error: Option<String>,
    /// The settings each module and the shell declares, by its name, in the order they did.
    declared: Vec<(String, Vec<SettingMeta>)>,
    /// The actions each declares, with the name of the module or shell that does.
    actions: Vec<(String, LayoutEngineAction)>,
    /// The binds their actions have by default, with the name of the module or shell whose they
    /// are.
    binds: Vec<(String, Bind)>,
    /// What a test writes to the file, which reads as a change.
    #[cfg(test)]
    written: Option<String>,
}

/// What a shell declared, kept while another loads in its place.
#[derive(Debug)]
pub struct Declarations {
    declared: Vec<(String, Vec<SettingMeta>)>,
    actions: Vec<(String, LayoutEngineAction)>,
    binds: Vec<(String, Bind)>,
}

impl Settings {
    /// The user's settings and binds, from the file at `path`.
    pub fn load(path: Option<PathBuf>) -> Self {
        let mut settings = Self {
            path: if cfg!(test) { None } else { path },
            ..Self::default()
        };
        settings.read();
        settings
    }

    /// Reads the file at `path` instead, as when another shell runs. Returns whether it's another
    /// file.
    pub fn set_path(&mut self, path: Option<PathBuf>) -> bool {
        let path = if cfg!(test) { None } else { path };
        if path == self.path {
            return false;
        }
        self.path = path;
        self.mtime = None;
        self.text.clear();
        self.file = ShellSettings::default();
        self.error = None;
        self.read();
        true
    }

    /// The user's binds for the running shell's actions, from the file's blocks. Binds for actions
    /// it doesn't declare, like another shell's, stay in the file and take no key.
    pub fn user_binds(&self) -> Vec<Bind> {
        self.file
            .binds
            .iter()
            .filter(|(_, bind)| self.declares(bind))
            .map(|(_, bind)| bind.clone())
            .collect()
    }

    /// The actions the file binds that the running shell doesn't declare, each with its block.
    pub fn undeclared_binds(&self) -> Vec<String> {
        let mut undeclared = Vec::new();
        for (block, bind) in &self.file.binds {
            if self.declares(bind) {
                continue;
            }
            let name = match bind_set::action_of(bind) {
                Some(niri_config::Action::ShellAction(name, _)) => name.clone(),
                action => format!("{action:?}"),
            };
            let named = format!("{block}.{name}");
            if !undeclared.contains(&named) {
                undeclared.push(named);
            }
        }
        undeclared
    }

    /// Whether `bind` runs an action the running shell declares.
    fn declares(&self, bind: &Bind) -> bool {
        match bind_set::action_of(bind) {
            Some(niri_config::Action::ShellAction(name, _)) => {
                self.actions.iter().any(|(_, action)| action.name == *name)
            }
            _ => false,
        }
    }

    /// The shell's actions the user turned off in the file's blocks.
    pub fn unbound(&self) -> Vec<niri_config::Action> {
        self.file
            .unbound
            .iter()
            .map(|(_, action)| action.clone())
            .collect()
    }

    /// Settings with `text` as the file, which isn't on disk.
    #[cfg(test)]
    pub fn from_text(text: &str) -> Self {
        let mut settings = Self::default();
        settings.take_text(String::from(text));
        settings
    }

    /// Reads the file again if it changed since it was read. Returns whether it did.
    pub fn reload_if_changed(&mut self) -> bool {
        #[cfg(test)]
        if let Some(text) = self.written.take() {
            self.take_text(text);
            return true;
        }
        let Some(path) = &self.path else {
            return false;
        };
        let mtime = path.metadata().and_then(|m| m.modified()).ok();
        if mtime == self.mtime {
            return false;
        }
        self.read();
        true
    }

    fn read(&mut self) {
        let Some(path) = &self.path else { return };
        self.mtime = path.metadata().and_then(|m| m.modified()).ok();
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(err) => {
                warn!("error reading the shell's settings: {err}");
                self.error = Some(err.to_string());
                return;
            }
        };
        self.take_text(text);
    }

    fn take_text(&mut self, text: String) {
        let parsed = ShellSettings::parse(&text);
        self.text = text;
        match parsed {
            Ok(file) => {
                self.file = file;
                self.error = None;
            }
            Err(err) => {
                // The last settings that read stay until the file is fixed.
                let report = format!("{:?}", miette::Report::new(err));
                warn!("error reading the shell's settings: {report}");
                self.error = Some(report);
            }
        }
    }

    /// Writes `text` as the file, as someone editing it does.
    #[cfg(test)]
    pub fn write_file(&mut self, text: &str) {
        self.written = Some(String::from(text));
    }

    /// Takes what the shell declared away, for a shell loading again to declare it anew.
    pub fn take_declarations(&mut self) -> Declarations {
        Declarations {
            declared: std::mem::take(&mut self.declared),
            actions: std::mem::take(&mut self.actions),
            binds: std::mem::take(&mut self.binds),
        }
    }

    /// Puts back what a shell declared, in place of what's declared now, as when the shell
    /// loading in its place fails to.
    pub fn put_back_declarations(&mut self, declarations: Declarations) {
        self.declared = declarations.declared;
        self.actions = declarations.actions;
        self.binds = declarations.binds;
    }

    /// Takes what module or shell `name` declares, its settings and actions as the JSON arrays
    /// that `checkSettings` and `checkActions` give, and returns its settings' values, by name.
    pub fn declare(
        &mut self,
        name: &str,
        settings: &str,
        actions: &str,
    ) -> anyhow::Result<serde_json::Value> {
        let declared: Vec<SettingMeta> = serde_json::from_str(settings)
            .with_context(|| format!("{name}'s settings are declared wrong"))?;
        for setting in &declared {
            warn_unknown_page(name, setting);
            setting
                .check_record()
                .map_err(|problem| anyhow!("{name}'s setting {problem}"))?;
            if let Err(problem) = setting.convert(&setting.default_values()) {
                bail!(
                    "{name}'s default for its setting {:?} is wrong: it {problem}",
                    setting.name
                );
            }
        }
        let actions = parse_actions(actions)
            .with_context(|| format!("{name}'s actions are declared wrong"))?;
        for action in &actions {
            if is_native_action(&action.name) {
                bail!(
                    "{name} declares {:?}, which is one of bento's own actions",
                    action.name
                );
            }
            let theirs = self
                .actions
                .iter()
                .find(|(owner, a)| a.name == action.name && owner != name);
            if let Some((owner, _)) = theirs {
                bail!(
                    "{name} declares the action {:?}, which {owner} declares too",
                    action.name
                );
            }
        }
        let mut binds = Vec::new();
        for action in &actions {
            for bind in &action.binds {
                let text = &bind.key;
                let key: Key = text.parse().map_err(|err| {
                    anyhow!(
                        "{name} binds its action {:?} to {text:?}, which isn't a key: {err}",
                        action.name
                    )
                })?;
                let theirs = self
                    .binds
                    .iter()
                    .find(|(owner, bind)| owner != name && bind.key.conflicts_with(&key));
                if let Some((owner, _)) = theirs {
                    bail!(
                        "{name} binds {text} to its action {:?}, which {owner} binds too",
                        action.name
                    );
                }
                let runs = bind_set::shell_action(&action.name, &bind.args);
                binds.push((String::from(name), bind_set::default_bind(key, runs)));
            }
        }
        match self.declared.iter_mut().find(|(n, _)| n == name) {
            Some((_, settings)) => *settings = declared,
            None => self.declared.push((String::from(name), declared)),
        }
        self.actions.retain(|(owner, _)| owner != name);
        let owned = actions
            .into_iter()
            .map(|action| (String::from(name), action));
        self.actions.extend(owned);
        self.binds.retain(|(owner, _)| owner != name);
        self.binds.extend(binds);
        Ok(self.values(name))
    }

    /// The binds the running shell's actions have by default.
    pub fn binds(&self) -> Vec<Bind> {
        self.binds.iter().map(|(_, bind)| bind.clone()).collect()
    }

    /// The actions the running shell declares, in the order they're declared, each with the
    /// module or shell that declares it.
    pub fn owned_actions(&self) -> Vec<(String, LayoutEngineAction)> {
        self.actions.clone()
    }

    /// The actions the running shell declares, in the order they're declared.
    pub fn actions(&self) -> Vec<LayoutEngineAction> {
        self.actions
            .iter()
            .map(|(_, action)| action.clone())
            .collect()
    }

    /// The text the file writes for `setting` in `block`, whether the running shell declares it or
    /// not, like a setting a module no longer has.
    pub fn written_text(&self, block: &str, setting: &str) -> Option<String> {
        let written = self
            .file
            .of(block)
            .into_iter()
            .rev()
            .find(|(s, _)| s == setting)?;
        match written.1.first()? {
            niri_config::TilingOption::String(text) => Some(text.clone()),
            _ => None,
        }
    }

    /// The values of `name`'s settings, by name: what the file sets, if it fits, or the default.
    pub fn values(&self, name: &str) -> serde_json::Value {
        let Some((_, declared)) = self.declared.iter().find(|(n, _)| n == name) else {
            return serde_json::json!({});
        };
        resolve_settings(declared, &[&self.file.of(name)])
    }

    /// The values of every module's and shell's settings, by its name.
    pub fn all_values(&self) -> serde_json::Value {
        let all = self
            .declared
            .iter()
            .map(|(name, _)| (name.clone(), self.values(name)));
        serde_json::Value::Object(all.collect())
    }

    /// Writes `name`'s setting `setting` to the file: `value` as it's written, or the default
    /// when it's the default or `null`, which stays out of the file.
    pub fn set(&mut self, name: &str, setting: &str, value: &str) -> anyhow::Result<()> {
        let declared = self
            .declared
            .iter()
            .find(|(n, _)| n == name)
            .and_then(|(_, declared)| declared.iter().find(|s| s.name == setting))
            .ok_or_else(|| anyhow!("{name} declares no setting {setting:?}"))?;
        // Pins and records are written as children, the rest as arguments and properties.
        let (written, is_default) = if declared.r#type == ValueType::Record {
            let value: serde_json::Value =
                serde_json::from_str(value).context("the value isn't JSON")?;
            let children = record_children(declared, &value)
                .map_err(|problem| anyhow!("{name}'s setting {setting:?} {problem}"))?;
            let is_default = children.is_empty();
            (Written::Children(children), is_default)
        } else {
            let value: Option<LayoutEngineOptionValue> =
                serde_json::from_str(value).context("the value isn't JSON")?;
            let is_default = value.is_none() || value == declared.default;
            let written = if declared.r#type == ValueType::Pins {
                Written::Children(pin_children(&value))
            } else {
                Written::Node(option_values(&value), option_properties(&value))
            };
            (written, is_default)
        };
        let write = |doc: &mut Document, path: &[&str]| match &written {
            Written::Children(children) => doc.set_with_children(path, Vec::new(), children),
            Written::Node(values, properties) => {
                doc.set_node(path, values.clone(), properties.clone())
            }
        };

        // Check it the way the file is read.
        let mut doc = Document::parse(format!("{name} {{\n}}\n"))?;
        let path = [name, setting];
        write(&mut doc, &path);
        let check = ShellSettings::parse(doc.text())?;
        let written = check
            .of(name)
            .pop()
            .map(|(_, values)| values)
            .unwrap_or_default();
        if let Err(problem) = declared.convert(&written) {
            bail!("{name}'s setting {setting:?} {problem}");
        }

        // The file as it is now, with what was typed in it since it was read. One with an error
        // is left as it is until it's fixed.
        let text = self.on_disk()?;
        if let Err(err) = ShellSettings::parse(&text) {
            warn!(
                "the shell's settings file has an error, so {name}'s setting {setting:?} isn't \
                 written: {:?}",
                miette::Report::new(err)
            );
            bail!("the settings file has an error, so it's left as it is");
        }
        // A list is written whole from what was read of it, so one the file has that doesn't read,
        // which reads as the default, isn't written over: the rest of it would be lost.
        if declared.is_list() {
            let file = ShellSettings::parse(&text)?;
            let written = file.of(name).into_iter().rev().find(|(s, _)| s == setting);
            if let Some(Err(problem)) = written.map(|(_, values)| declared.convert(&values)) {
                bail!(
                    "{name}'s setting {setting:?} in the settings file {problem}, so it's left as \
                     it is until that's fixed"
                );
            }
        }
        let mut doc = Document::parse(text)?;
        if is_default {
            doc.remove(&path);
        } else {
            write(&mut doc, &path);
        }
        let text = String::from(doc.text());
        #[cfg(test)]
        {
            self.written = None;
        }
        if let Some(file) = &self.path {
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(file, &text)
                .with_context(|| format!("error writing {}", file.display()))?;
            self.mtime = file.metadata().and_then(|m| m.modified()).ok();
        }
        self.take_text(text);
        Ok(())
    }

    /// The file's text as it is now: empty while it doesn't exist.
    fn on_disk(&self) -> anyhow::Result<String> {
        #[cfg(test)]
        if let Some(text) = &self.written {
            return Ok(text.clone());
        }
        let Some(file) = &self.path else {
            if cfg!(test) {
                return Ok(self.text.clone());
            }
            bail!("the shell has no settings file, so its settings can't change");
        };
        match std::fs::read_to_string(file) {
            Ok(text) => Ok(text),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(err) => Err(err).with_context(|| format!("error reading {}", file.display())),
        }
    }

    /// What the file sets that nothing running declares, as `name` for a whole block or
    /// `name.setting`, and the settings it sets to what doesn't fit, with why.
    pub fn problems(&self) -> (Vec<String>, Vec<String>) {
        let mut unused = Vec::new();
        let mut wrong = Vec::new();
        for (name, settings) in &self.file.blocks {
            let Some((_, declared)) = self.declared.iter().find(|(n, _)| n == name) else {
                if !unused.contains(name) {
                    unused.push(name.clone());
                }
                continue;
            };
            for (setting, values) in settings {
                match declared.iter().find(|s| s.name == *setting) {
                    None => unused.push(format!("{name}.{setting}")),
                    Some(meta) => {
                        if let Err(problem) = meta.convert(values) {
                            wrong.push(format!("{name}.{setting} {problem}"));
                        }
                    }
                }
            }
        }
        (unused, wrong)
    }

    /// Says in the log what the file sets that isn't used, and what doesn't fit.
    pub fn warn_problems(&self) {
        let (unused, wrong) = self.problems();
        if !unused.is_empty() {
            warn!(
                "the shell's settings file sets what the running shell doesn't declare, which \
                 stays in the file: {}",
                unused.join(", ")
            );
        }
        let undeclared = self.undeclared_binds();
        if !undeclared.is_empty() {
            warn!(
                "the shell's settings file binds actions the running shell doesn't declare, \
                 which take no key and stay in the file: {}",
                undeclared.join(", ")
            );
        }
        for problem in wrong {
            warn!("the shell's setting {problem}, so it's left at its default");
        }
    }

    /// Each module's and shell's settings with their values, for bento's settings.
    pub fn ipc(&self) -> Vec<(String, Vec<LayoutEngineOption>)> {
        let blocks = self
            .declared
            .iter()
            .filter(|(_, declared)| !declared.is_empty());
        let blocks = blocks.map(|(name, declared)| {
            let values: EngineSettings = self.file.of(name);
            (name.clone(), ipc_settings(declared, &values))
        });
        blocks.collect()
    }

    /// Why the file can't be read, if it can't.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

/// How a setting is written: as a node's arguments and properties, or as its children.
enum Written {
    Node(Vec<Value>, Vec<(String, Value)>),
    Children(Vec<Child>),
}

/// The children that records are written as, from a module's list of objects: one node each,
/// named for what it is, with fields of one value as properties, and lists, gradients, pins and
/// records as children. Fields at their defaults are left out, as settings are.
fn record_children(
    declared: &SettingMeta,
    value: &serde_json::Value,
) -> Result<Vec<Child>, String> {
    let item = declared.item.clone().unwrap_or_default();
    let records = match value {
        serde_json::Value::Null => return Ok(Vec::new()),
        serde_json::Value::Array(records) => records,
        _ => return Err(format!("takes a list of `{item}`s")),
    };
    let mut children = Vec::new();
    for record in records {
        let serde_json::Value::Object(fields) = record else {
            return Err(format!("takes `{item}`s as objects of their fields"));
        };
        if let Some(name) = fields
            .keys()
            .find(|name| !declared.fields.iter().any(|field| field.name == **name))
        {
            return Err(format!(
                "has a `{item}` with `{name}`, which a `{item}` doesn't have"
            ));
        }
        let mut child = Child {
            name: item.clone(),
            args: Vec::new(),
            properties: Vec::new(),
            children: Vec::new(),
        };
        for field in &declared.fields {
            let Some(value) = fields.get(&field.name).filter(|value| !value.is_null()) else {
                continue;
            };
            if field.r#type == ValueType::Record {
                let records = record_children(field, value)?;
                if !records.is_empty() {
                    child.children.push(Child {
                        name: field.name.clone(),
                        args: Vec::new(),
                        properties: Vec::new(),
                        children: records,
                    });
                }
                continue;
            }
            let value: LayoutEngineOptionValue = serde_json::from_value(value.clone())
                .map_err(|_| format!("has a `{item}` whose `{}` isn't a value", field.name))?;
            if field.default.as_ref() == Some(&value) {
                continue;
            }
            let value = Some(value);
            let (args, properties) = (option_values(&value), option_properties(&value));
            if field.r#type == ValueType::Pins {
                child.children.push(Child {
                    name: field.name.clone(),
                    args: Vec::new(),
                    properties: Vec::new(),
                    children: pin_children(&value),
                });
            } else if !field.is_list() && properties.is_empty() && args.len() == 1 {
                child
                    .properties
                    .push((field.name.clone(), args.into_iter().next().unwrap()));
            } else {
                child.children.push(Child {
                    name: field.name.clone(),
                    args,
                    properties,
                    children: Vec::new(),
                });
            }
        }
        children.push(child);
    }
    Ok(children)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const TASKBAR: &str = r#"[
        { "name": "pinned", "type": "string", "list": true, "default": [] },
        { "name": "size", "type": "number", "default": 40 }
    ]"#;

    #[test]
    fn a_module_gets_what_the_file_sets_or_its_defaults() {
        let mut settings = Settings::from_text("taskbar {\n    pinned \"firefox\" \"foot\"\n}\n");
        let values = settings.declare("taskbar", TASKBAR, "[]").unwrap();
        assert_eq!(
            values,
            json!({ "pinned": ["firefox", "foot"], "size": 40.0 })
        );
    }

    #[test]
    fn a_setting_that_does_not_fit_is_its_default_and_said_so() {
        let mut settings =
            Settings::from_text("taskbar {\n    size \"big\"\n    gone 1\n}\nold {\n}\n");
        let values = settings.declare("taskbar", TASKBAR, "[]").unwrap();
        assert_eq!(values["size"], json!(40.0));
        let (unused, wrong) = settings.problems();
        assert_eq!(unused, ["taskbar.gone", "old"]);
        assert_eq!(wrong, ["taskbar.size must be a number"]);
    }

    #[test]
    fn a_module_writes_its_settings_into_the_file_and_leaves_the_rest() {
        let text = "// Mine.\nclock {\n    seconds true\n}\n";
        let mut settings = Settings::from_text(text);
        settings.declare("taskbar", TASKBAR, "[]").unwrap();
        settings.set("taskbar", "pinned", r#"["firefox"]"#).unwrap();
        assert_eq!(settings.values("taskbar")["pinned"], json!(["firefox"]));
        assert!(settings.text.starts_with(text));

        // The default stays out of the file.
        settings.set("taskbar", "pinned", "[]").unwrap();
        assert!(!settings.text.contains("pinned"));

        let wrong = settings.set("taskbar", "size", r#""big""#);
        assert!(wrong.is_err());
        assert!(settings.set("taskbar", "nothing", "1").is_err());
    }

    #[test]
    fn pins_are_read_and_written_as_apps_and_groups() {
        const START: &str = r#"[{ "name": "pinned", "type": "pins", "default": [] }]"#;
        let text = "start-menu {\n    pinned {\n        app \"firefox\"\n    }\n}\n";
        let mut settings = Settings::from_text(text);
        let values = settings.declare("start-menu", START, "[]").unwrap();
        assert_eq!(values, json!({ "pinned": ["firefox"] }));

        let pins = r#"["foot", { "group": "Games", "apps": ["steam", "heroic"] }, "firefox"]"#;
        settings.set("start-menu", "pinned", pins).unwrap();
        assert_eq!(
            settings.text,
            "start-menu {\n    pinned {\n        app \"foot\"\n        group \"Games\" {\n            \
             app \"steam\"\n            app \"heroic\"\n        }\n        app \"firefox\"\n    \
             }\n}\n"
        );
        assert_eq!(
            settings.values("start-menu")["pinned"],
            serde_json::from_str::<serde_json::Value>(pins).unwrap()
        );

        // A group's apps are all it has.
        let wrong = Settings::from_text(
            "start-menu {\n    pinned {\n        group \"G\" { size 1; }\n    }\n}\n",
        );
        assert!(wrong.error().is_some());
    }

    const LOADOUTS: &str = r#"[{
        "name": "saved", "type": "record", "list": true, "item": "loadout", "default": [],
        "fields": [
            { "name": "name", "type": "string", "default": null },
            { "name": "pinned", "type": "boolean", "default": false },
            { "name": "places", "type": "record", "list": true, "item": "place", "default": [],
              "fields": [
                { "name": "workspace", "type": "string", "default": null },
                { "name": "monitor", "type": "string", "default": null }
              ] }
        ]
    }]"#;

    #[test]
    fn records_are_read_and_written_as_children_with_their_fields() {
        let text = "loadouts {\n    saved {\n        loadout name=\"main\" {\n            places {\n                place workspace=\"Main\" monitor=\"DP-2\"\n            }\n        }\n        loadout {\n            name \"empty\"\n            pinned true\n        }\n    }\n}\n";
        let mut settings = Settings::from_text(text);
        let values = settings.declare("loadouts", LOADOUTS, "[]").unwrap();
        assert_eq!(
            values,
            json!({ "saved": [
                { "name": "main", "pinned": false,
                  "places": [{ "workspace": "Main", "monitor": "DP-2" }] },
                { "name": "empty", "pinned": true, "places": [] },
            ] })
        );

        let saved = json!([{
            "name": "work", "pinned": true,
            "places": [
                { "workspace": "code", "monitor": "DP-1" },
                { "workspace": "chat", "monitor": "DP-2" },
            ],
        }]);
        settings
            .set("loadouts", "saved", &saved.to_string())
            .unwrap();
        assert_eq!(
            settings.text,
            "loadouts {\n    saved {\n        loadout name=\"work\" pinned=true {\n            \
             places {\n                place workspace=\"code\" monitor=\"DP-1\"\n                \
             place workspace=\"chat\" monitor=\"DP-2\"\n            }\n        }\n    }\n}\n"
        );
        assert_eq!(settings.values("loadouts")["saved"], saved);

        // None is the default, which leaves the file.
        settings.set("loadouts", "saved", "[]").unwrap();
        assert!(!settings.text.contains("saved"), "{}", settings.text);
    }

    #[test]
    fn a_record_has_what_it_declares() {
        // A field it doesn't have, one it needs and lacks, and a node of another name.
        for wrong in [
            "loadout name=\"a\" colour=\"red\"",
            "loadout pinned=true",
            "layout name=\"a\"",
        ] {
            let text = format!("loadouts {{\n    saved {{\n        {wrong}\n    }}\n}}\n");
            let mut settings = Settings::from_text(&text);
            let values = settings.declare("loadouts", LOADOUTS, "[]").unwrap();
            assert_eq!(values["saved"], json!([]), "{wrong}");
            let (_, problems) = settings.problems();
            assert_eq!(problems.len(), 1, "{wrong}: {problems:?}");
        }

        let mut settings = Settings::from_text("");
        let unknown = json!([{ "name": "a", "colour": "red" }]).to_string();
        settings.declare("loadouts", LOADOUTS, "[]").unwrap();
        assert!(settings.set("loadouts", "saved", &unknown).is_err());

        // A record names its nodes, and has fields.
        let nameless = r#"[{ "name": "saved", "type": "record", "default": [],
            "fields": [{ "name": "name", "type": "string" }] }]"#;
        assert!(settings.declare("loadouts", nameless, "[]").is_err());
        let empty = r#"[{ "name": "saved", "type": "record", "item": "loadout", "default": [] }]"#;
        assert!(settings.declare("loadouts", empty, "[]").is_err());
    }

    #[test]
    fn a_list_that_doesnt_read_isnt_written_over() {
        // One loadout with a typo makes the whole list read as none, the default.
        let text = "loadouts {\n    saved {\n        loadout name=\"main\"\n        loadout \
                    name=\"chat\" {\n            places {\n                place \
                    workspace=\"x\" monitr=\"DP-2\"\n            }\n        }\n    }\n}\n";
        let mut settings = Settings::from_text(text);
        let values = settings.declare("loadouts", LOADOUTS, "[]").unwrap();
        assert_eq!(values["saved"], json!([]));
        // Saving what it read with one more would lose the rest, so it isn't written.
        let one = json!([{ "name": "new", "pinned": false, "places": [] }]).to_string();
        assert!(settings.set("loadouts", "saved", &one).is_err());
        assert_eq!(settings.text, text);

        // A single value is written over all the same: what's written doesn't come from it.
        const CLOCK: &str = r#"[{ "name": "format", "type": "string", "default": "%H:%M" }]"#;
        let mut settings = Settings::from_text("clock {\n    format 12\n}\n");
        settings.declare("clock", CLOCK, "[]").unwrap();
        settings.set("clock", "format", r#""%H""#).unwrap();
        assert_eq!(settings.text, "clock {\n    format \"%H\"\n}\n");
    }

    #[test]
    fn a_setting_with_children_says_it_takes_arguments() {
        const CLOCK: &str = r#"[{ "name": "format", "type": "string", "default": "%H:%M" }]"#;
        let text = "clock {\n    format {\n        \"%H:%M\"\n    }\n}\n";
        let mut settings = Settings::from_text(text);
        settings.declare("clock", CLOCK, "[]").unwrap();
        let (_, wrong) = settings.problems();
        assert_eq!(wrong.len(), 1, "{wrong:?}");
        assert!(
            wrong[0].contains("takes its values as arguments, not children"),
            "{wrong:?}"
        );
    }

    #[test]
    fn only_pins_take_apps_as_children() {
        const CLOCK: &str = r#"[{ "name": "format", "type": "string", "default": "%H:%M" }]"#;
        let text = "clock {\n    format {\n        app \"%H\"\n    }\n}\n";
        let mut settings = Settings::from_text(text);
        let values = settings.declare("clock", CLOCK, "[]").unwrap();
        assert_eq!(values["format"], json!("%H:%M"));
        let (_, wrong) = settings.problems();
        assert_eq!(wrong.len(), 1, "{wrong:?}");
    }

    #[test]
    fn a_setting_is_not_written_over_a_file_that_has_an_error() {
        let mut settings = Settings::from_text("clock {\n    seconds true\n}\n");
        settings.declare("taskbar", TASKBAR, "[]").unwrap();
        // Typed since it was last read, with an error.
        let typed = "clock {\n    seconds true\n}\nwindows {\n    height 60\n";
        settings.write_file(typed);
        assert!(settings.set("taskbar", "pinned", r#"["firefox"]"#).is_err());
        // Read, as it is too once bento sees it changed.
        assert!(settings.reload_if_changed());
        assert!(settings.error().is_some());
        assert!(settings.set("taskbar", "pinned", r#"["firefox"]"#).is_err());
        assert_eq!(settings.text, typed);
        assert!(settings.error().is_some());
        assert_eq!(settings.values("taskbar")["pinned"], json!([]));

        // Fixed, it takes settings again.
        let fixed = "clock {\n    seconds true\n}\nwindows {\n    height 60\n}\n";
        settings.write_file(fixed);
        settings.set("taskbar", "pinned", r#"["firefox"]"#).unwrap();
        assert!(settings.text.starts_with(fixed), "{}", settings.text);
    }

    #[test]
    fn modules_declare_actions_that_no_other_module_or_bento_has() {
        let mut settings = Settings::from_text("");
        let switch = r#"[{ "name": "switch-audio-output", "description": "Switch.", "args": [] }]"#;
        settings.declare("sound", "[]", switch).unwrap();
        let names: Vec<String> = settings.actions().into_iter().map(|a| a.name).collect();
        assert_eq!(names, ["switch-audio-output"]);
        // Declaring again, as a shell loading again does, replaces its own.
        settings.declare("sound", "[]", switch).unwrap();
        assert_eq!(settings.actions().len(), 1);

        let err = settings.declare("mixer", "[]", switch).unwrap_err();
        assert!(format!("{err:#}").contains("sound declares too"), "{err:#}");
        let native = r#"[{ "name": "close-window", "args": [] }]"#;
        assert!(settings.declare("mixer", "[]", native).is_err());
    }

    #[test]
    fn an_action_can_have_a_key_by_default() {
        let mut settings = Settings::from_text("");
        let start = r#"[{ "name": "toggle-start-menu", "args": [], "binds": [{ "key": "Mod" }] }]"#;
        let clipboard =
            r#"[{ "name": "toggle-clipboard", "args": [], "binds": [{ "key": "Mod+V" }] }]"#;
        settings.declare("start-menu", "[]", start).unwrap();
        settings.declare("clipboard", "[]", clipboard).unwrap();
        let binds = settings.binds();
        use niri_config::binds::{Action, BoundAction};
        let shell = |name: &str| Action::ShellAction(String::from(name), Vec::new());
        // Mod alone runs it as it's let go, so Mod still works with other keys.
        assert_eq!(binds[0].key, "Mod".parse().unwrap());
        assert_eq!(
            binds[0].action,
            BoundAction::Release(shell("toggle-start-menu"))
        );
        assert_eq!(binds[1].key, "Mod+V".parse().unwrap());
        assert_eq!(
            binds[1].action,
            BoundAction::Press(shell("toggle-clipboard"))
        );

        // A key another module binds, or one that isn't a key, is a wrong declaration.
        let taken = r#"[{ "name": "toggle-launcher", "args": [], "binds": [{ "key": "Mod" }] }]"#;
        let err = settings.declare("launcher", "[]", taken).unwrap_err();
        assert!(
            format!("{err:#}").contains("start-menu binds too"),
            "{err:#}"
        );
        let wrong =
            r#"[{ "name": "toggle-launcher", "args": [], "binds": [{ "key": "Mod+Nothing" }] }]"#;
        assert!(settings.declare("launcher", "[]", wrong).is_err());
        // Loading again, a module's binds are its new ones.
        settings.declare("start-menu", "[]", "[]").unwrap();
        assert_eq!(settings.binds().len(), 1);
    }

    #[test]
    fn only_binds_for_actions_the_running_shell_declares_count() {
        // A bind left from the unix shell's launcher, under the windows shell's start menu.
        let text = "launcher {\n    binds {\n        Mod+D { toggle-launcher; }\n    }\n}\n\
                    start-menu {\n    binds {\n        Mod+S { toggle-start-menu; }\n    }\n}\n";
        let mut settings = Settings::from_text(text);
        let start = r#"[{ "name": "toggle-start-menu", "args": [], "binds": [{ "key": "Mod" }] }]"#;
        settings.declare("start-menu", "[]", start).unwrap();
        let keys: Vec<Key> = settings.user_binds().into_iter().map(|b| b.key).collect();
        assert_eq!(keys, ["Mod+S".parse().unwrap()]);
        // Said once, as the file is read, not as keys are pressed.
        assert_eq!(settings.undeclared_binds(), ["launcher.toggle-launcher"]);
    }

    #[test]
    fn a_wrong_default_is_a_wrong_declaration() {
        let mut settings = Settings::from_text("");
        let declared = r#"[{ "name": "size", "type": "number", "default": "big" }]"#;
        assert!(settings.declare("taskbar", declared, "[]").is_err());
    }
}
