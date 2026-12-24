//! The JS engine that runs the tiling layout.
//!
//! There is one engine per thread, holding the current layout module and its one instance, which
//! sees the whole session. bento and the layout talk in JSON through the prelude, see
//! `resources/layouts/prelude/` for it and `resources/layouts/bento-layout.d.ts` for the API.
//!
//! The engine has no access to files, the network or other modules, and every call has a time
//! limit, so a broken layout can't hang the compositor.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use anyhow::{anyhow, Context as _};
use niri_config::edit::{option_properties, option_values, pin_children, Document};
use niri_config::{
    resolve_gradient, Color, EngineSettings, OutputName, Tiling, TilingLayout, TilingOption,
};
use niri_ipc::{
    LayoutEngineAction, LayoutEngineActionArg, LayoutEngineActionArgType, LayoutEngineBind,
    LayoutEngineOption, LayoutEngineOptionType, LayoutEngineOptionValue, LayoutEngineSource,
    LayoutEngineWindowRule, SizeChange,
};
use rquickjs::loader::{BuiltinLoader, BuiltinResolver, ImportAttributes, Resolver};
use rquickjs::{CatchResultExt as _, Context, Ctx, Function, Module, Object, Persistent, Runtime};
use serde::{Deserialize, Deserializer};
use serde_json::json;

use crate::layout::groups;
use crate::utils::get_thread_time;

/// The prelude's entry point, which imports the rest.
const PRELUDE: &str = include_str!("../../../resources/layouts/prelude/index.js");

/// The prelude's other modules, by the name they import each other with.
const PRELUDE_MODULES: &[(&str, &str)] = &[
    (
        "bento:prelude/declare.js",
        include_str!("../../../resources/layouts/prelude/declare.js"),
    ),
    (
        "bento:prelude/events.js",
        include_str!("../../../resources/layouts/prelude/events.js"),
    ),
    (
        "bento:prelude/groups.js",
        include_str!("../../../resources/layouts/prelude/groups.js"),
    ),
    (
        "bento:prelude/nodes.js",
        include_str!("../../../resources/layouts/prelude/nodes.js"),
    ),
    (
        "bento:prelude/objects.js",
        include_str!("../../../resources/layouts/prelude/objects.js"),
    ),
    (
        "bento:prelude/search.js",
        include_str!("../../../resources/layouts/prelude/search.js"),
    ),
];

/// Layouts that ship with bento.
const BUILT_IN: &[(&str, &str)] = &[
    ("bento", include_str!("../../../resources/layouts/bento.js")),
    ("niri", include_str!("../../../resources/layouts/niri.js")),
    (
        "windows11",
        include_str!("../../../resources/layouts/windows11.js"),
    ),
    ("fallback", FALLBACK),
];

/// The layout used when the configured one fails to load: windows side by side. It has no actions:
/// the binds in the engine's file are for the engine that failed.
const FALLBACK: &str = r#"
export const meta = { api: 2, name: "fallback" };
export default function create(bento) {
    const place = (windows) => {
        windows.forEach((win, i) => {
            const ws = win.workspace;
            const gaps = ws.config.gaps;
            const area = ws.tilingArea;
            const w = Math.max(1, (area.w - gaps) / 2 - gaps);
            const x = area.x + gaps + i * (w + gaps);
            win.place({ x, y: area.y + gaps, w, h: area.h - gaps * 2 });
        });
    };
    const show = (win) => {
        const ws = win.workspace;
        const area = ws.tilingArea;
        const rect = win.rect;
        if (rect.x < ws.camera.x + area.x || ws.camera.x + area.x + area.w < rect.x + rect.w) {
            ws.camera.move({ x: rect.x - area.x - ws.config.gaps });
        }
    };
    bento.addEventListener("windowadd", (e) => {
        const win = e.window;
        const ws = win.workspace;
        place(ws.windows);
        if (e.activate || ws.focused === null) {
            win.focus();
            show(win);
        }
        win.addEventListener("remove", () => {
            const rest = ws.windows.filter((other) => other !== win);
            const i = ws.windows.indexOf(win);
            place(rest);
            // bento may have taken the focus off the window already.
            if ((ws.focused === win || ws.focused === null) && rest.length > 0) {
                const next = rest[Math.min(i, rest.length - 1)];
                next.focus();
                show(next);
            }
        });
    });
}
"#;

/// How long a layout call may run before it's stopped, in [`get_thread_time`].
const CALL_TIME_LIMIT: Duration = Duration::from_millis(250);

/// Memory the layout may use.
const MEMORY_LIMIT: usize = 64 * 1024 * 1024;

thread_local! {
    static ENGINE: RefCell<Option<Engine>> = const { RefCell::new(None) };
    /// Why the configured layout last failed to load.
    static LOAD_ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
    static GENERATION: Cell<u64> = const { Cell::new(0) };
}

/// What the layout says about itself when it loads.
#[derive(Debug, Clone, Deserialize)]
pub struct LayoutMeta {
    pub name: String,
    pub description: Option<String>,
    #[serde(deserialize_with = "deserialize_actions")]
    pub actions: Vec<LayoutEngineAction>,
    pub settings: Vec<SettingMeta>,
    #[serde(rename = "windowRules")]
    pub window_rules: Vec<SettingMeta>,
    /// Whether bento's floating layer exists under this layout.
    pub floating: bool,
    /// Whether the layout minimizes windows: apps are told they can ask, and their asking reaches
    /// the layout.
    #[serde(default)]
    pub minimize: bool,
    /// Whether windows move freely under the layout, the way floating windows do: a drag takes a
    /// window at once, a title bar drag always moves it, and bento never scrolls the view.
    #[serde(default, rename = "freeDrag")]
    pub free_drag: bool,
}

impl LayoutMeta {
    pub fn action(&self, name: &str) -> Option<&LayoutEngineAction> {
        self.actions.iter().find(|action| action.name == name)
    }
}

/// An action as the prelude reports it, with argument types spelled like in the engine's `meta`.
#[derive(Deserialize)]
struct ActionMeta {
    name: String,
    description: Option<String>,
    args: Vec<ArgMeta>,
    #[serde(default)]
    binds: Vec<LayoutEngineBind>,
    #[serde(default)]
    important: bool,
}

#[derive(Deserialize)]
struct ArgMeta {
    name: String,
    r#type: Option<ArgType>,
    default: Option<LayoutEngineOptionValue>,
    choices: Vec<String>,
    description: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum ArgType {
    Boolean,
    Number,
    String,
    Choice,
    Size,
    Workspace,
    Monitor,
}

fn deserialize_actions<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<LayoutEngineAction>, D::Error> {
    let actions = Vec::<ActionMeta>::deserialize(deserializer)?;
    let arg = |arg: ArgMeta| LayoutEngineActionArg {
        name: arg.name,
        r#type: arg.r#type.map(|r#type| match r#type {
            ArgType::Boolean => LayoutEngineActionArgType::Boolean,
            ArgType::Number => LayoutEngineActionArgType::Number,
            ArgType::String => LayoutEngineActionArgType::String,
            ArgType::Choice => LayoutEngineActionArgType::Choice,
            ArgType::Size => LayoutEngineActionArgType::Size,
            ArgType::Workspace => LayoutEngineActionArgType::Workspace,
            ArgType::Monitor => LayoutEngineActionArgType::Monitor,
        }),
        default: arg.default,
        optional: false,
        property: false,
        choices: arg.choices,
        description: arg.description,
    };
    let actions = actions.into_iter().map(|action| LayoutEngineAction {
        name: action.name,
        description: action.description,
        args: action.args.into_iter().map(arg).collect(),
        binds: action.binds,
        important: action.important,
    });
    Ok(actions.collect())
}

/// Actions as the prelude's `checkActions` gives them, which engines and shells declare alike.
pub fn parse_actions(json: &str) -> serde_json::Result<Vec<LayoutEngineAction>> {
    deserialize_actions(&mut serde_json::Deserializer::from_str(json))
}

/// Whether `name` is one of bento's own actions, as binds and `bento msg action` write it.
pub fn is_native_action(name: &str) -> bool {
    use clap::Subcommand as _;

    let actions = niri_ipc::Action::augment_subcommands(clap::Command::new("action"));
    actions.find_subcommand(name).is_some()
}

/// Reads a `Size` argument, written like `"50%"`, `"+10%"` or `"800"`.
pub fn size_arg(value: &TilingOption) -> Option<SizeChange> {
    match value {
        TilingOption::String(value) => value.parse().ok(),
        // Numbers come from configs and the command line, like `800` or `-100`.
        TilingOption::Number(value) => value.to_string().parse().ok(),
        TilingOption::Bool(_)
        | TilingOption::Gradient(_)
        | TilingOption::Pin(_)
        | TilingOption::Group(_)
        | TilingOption::Record(_) => None,
    }
}

/// A setting that an engine or a shell declares, or a property an engine's window rules can set.
#[derive(Debug, Clone, Deserialize)]
pub struct SettingMeta {
    pub name: String,
    pub r#type: ValueType,
    /// Whether the value is a list, written as several arguments.
    #[serde(default)]
    pub list: bool,
    /// As written in the layout's file, like `"50%"`, or a list of them. `None` for no value,
    /// which a size takes to leave it to the window.
    pub default: Option<LayoutEngineOptionValue>,
    #[serde(default)]
    pub choices: Vec<String>,
    pub description: Option<String>,
    /// The page of bento Settings it shows on, and the group there.
    #[serde(default)]
    pub page: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
    /// For a record, what each one's node is named, like `place`.
    #[serde(default)]
    pub item: Option<String>,
    /// For a record, its fields, declared as settings are.
    #[serde(default)]
    pub fields: Vec<SettingMeta>,
}

/// The type of a setting's values, spelled like in the layout's `meta`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ValueType {
    Boolean,
    Number,
    String,
    Choice,
    Size,
    Color,
    Gradient,
    Folder,
    Pins,
    /// A list of records, each a child with fields of their own types, which only the shell's
    /// settings have.
    Record,
}

impl ValueType {
    fn ipc(self) -> LayoutEngineOptionType {
        match self {
            Self::Boolean => LayoutEngineOptionType::Boolean,
            Self::Number => LayoutEngineOptionType::Number,
            Self::String => LayoutEngineOptionType::String,
            Self::Choice => LayoutEngineOptionType::Choice,
            Self::Size => LayoutEngineOptionType::Size,
            Self::Color => LayoutEngineOptionType::Color,
            Self::Gradient => LayoutEngineOptionType::Gradient,
            Self::Folder => LayoutEngineOptionType::Folder,
            Self::Pins => LayoutEngineOptionType::Pins,
            Self::Record => LayoutEngineOptionType::Record,
        }
    }
}

impl SettingMeta {
    /// The default, as the values it's written with in the layout's file.
    pub fn default_values(&self) -> Vec<TilingOption> {
        match &self.default {
            None => Vec::new(),
            Some(LayoutEngineOptionValue::List(values)) => {
                values.iter().filter_map(scalar_option).collect()
            }
            Some(value) => scalar_option(value).into_iter().collect(),
        }
    }

    /// Converts values written in the layout's file to what the layout receives: booleans,
    /// numbers, strings, choices and colours as they are, sizes as `{ proportion }` or
    /// `{ fixed }`, and gradients as `{ from, to, angle, relativeTo, in }` with what was written.
    /// A list setting gets a list, and a size or a gradient with no value is `null`: the window
    /// decides, or there is none.
    pub fn convert(&self, values: &[TilingOption]) -> Result<serde_json::Value, String> {
        if self.r#type == ValueType::Record {
            let records: Result<Vec<_>, _> =
                values.iter().map(|v| self.convert_record(v)).collect();
            return records.map(serde_json::Value::Array);
        }
        // The shell's file reads every child that isn't a pin as a record, before it's known
        // which settings take them; only records do.
        if self.r#type != ValueType::Pins
            && values.iter().any(|v| matches!(v, TilingOption::Record(_)))
        {
            return Err(String::from("takes its values as arguments, not children"));
        }
        if self.is_list() {
            let values: Result<Vec<_>, _> = values.iter().map(|v| self.convert_one(v)).collect();
            return values.map(serde_json::Value::Array);
        }
        match values {
            [] if matches!(self.r#type, ValueType::Size | ValueType::Gradient) => {
                Ok(serde_json::Value::Null)
            }
            [] => Err(String::from("needs a value")),
            [value] => self.convert_one(value),
            values => Err(format!("takes one value, not {}", values.len())),
        }
    }

    fn convert_one(&self, value: &TilingOption) -> Result<serde_json::Value, String> {
        match (self.r#type, value) {
            (ValueType::Boolean, TilingOption::Bool(value)) => Ok(json!(value)),
            (ValueType::Number, TilingOption::Number(value)) => Ok(json!(value)),
            (ValueType::String, TilingOption::String(value)) => Ok(json!(value)),
            (ValueType::Choice, TilingOption::String(value)) if self.choices.contains(value) => {
                Ok(json!(value))
            }
            (ValueType::Size, value) => match size_arg(value) {
                Some(SizeChange::SetProportion(percent)) => {
                    Ok(json!({ "proportion": percent / 100. }))
                }
                Some(SizeChange::SetFixed(pixels)) => Ok(json!({ "fixed": pixels })),
                _ => Err(String::from(r#"must be a size, like "50%" or "800""#)),
            },
            (ValueType::Color, TilingOption::String(value)) => Color::from_hex(value)
                .map(|_| json!(value))
                .map_err(|_| String::from(r##"must be a colour, like "#rrggbb" or "#rrggbbaa""##)),
            (ValueType::Folder, TilingOption::String(value)) if !value.is_empty() => {
                Ok(json!(value))
            }
            (ValueType::Gradient, TilingOption::Gradient(gradient)) => resolve_gradient(gradient)
                .map(|_| json!(gradient))
                .map_err(|err| format!("has an invalid gradient, {err}")),
            (ValueType::Boolean, _) => Err(String::from("must be true or false")),
            (ValueType::Number, _) => Err(String::from("must be a number")),
            (ValueType::String, _) => Err(String::from("must be a string")),
            (ValueType::Choice, _) => Err(format!("must be one of {:?}", self.choices)),
            (ValueType::Color, _) => Err(String::from(
                r##"must be a colour, like "#rrggbb" or "#rrggbbaa""##,
            )),
            (ValueType::Gradient, _) => Err(String::from(
                r##"must be a gradient, like `from="#000" to="#fff"`"##,
            )),
            (ValueType::Pins, TilingOption::String(app) | TilingOption::Pin(app))
                if !app.is_empty() =>
            {
                Ok(json!(app))
            }
            (ValueType::Pins, TilingOption::Group(group)) => Ok(json!(group)),
            (ValueType::Folder, _) => Err(String::from(r#"must be a folder, like "~/Documents""#)),
            (ValueType::Pins, _) => Err(String::from(
                r#"must be pinned apps, like `app "firefox"` or `group "Games" { app "steam"; }`"#,
            )),
            (ValueType::Record, value) => self.convert_record(value),
        }
    }

    /// A record as an object of its fields' values, by name: each converted by its own type,
    /// and its default where it isn't written. A record field that isn't written has none.
    fn convert_record(&self, value: &TilingOption) -> Result<serde_json::Value, String> {
        let item = self.item.as_deref().unwrap_or_default();
        let TilingOption::Record(record) = value else {
            return Err(format!("must be `{item}`s, written as children"));
        };
        if record.item != item {
            return Err(format!(
                "has `{}`, where it takes `{item}`s",
                record.item.escape_default()
            ));
        }
        if let Some((name, _)) = record
            .fields
            .iter()
            .find(|(name, _)| !self.fields.iter().any(|field| field.name == *name))
        {
            return Err(format!(
                "has a `{item}` with `{}`, which a `{item}` doesn't have",
                name.escape_default()
            ));
        }
        let mut object = serde_json::Map::new();
        for field in &self.fields {
            // Written twice, the last one counts, as with settings.
            let written = record
                .fields
                .iter()
                .rev()
                .find(|(name, _)| *name == field.name);
            let values = match written {
                Some((_, values)) => values.clone(),
                None if field.r#type == ValueType::Record || field.default.is_some() => {
                    field.default_values()
                }
                None => {
                    return Err(format!("has a `{item}` without `{}`", field.name));
                }
            };
            let value = field
                .convert(&values)
                .map_err(|problem| format!("has a `{item}` whose `{}` {problem}", field.name))?;
            object.insert(field.name.clone(), value);
        }
        Ok(serde_json::Value::Object(object))
    }

    /// Whether its value is a list: one declared so, and pins and records, which always are.
    pub fn is_list(&self) -> bool {
        self.list || matches!(self.r#type, ValueType::Pins | ValueType::Record)
    }

    /// Checks what a record declares: the name of its nodes, which pins' children don't have,
    /// and its fields, whose defaults fit them. Other types have neither.
    pub fn check_record(&self) -> Result<(), String> {
        if self.r#type != ValueType::Record {
            if self.item.is_some() || !self.fields.is_empty() {
                return Err(format!(
                    "{:?} has fields, which only a record has",
                    self.name
                ));
            }
            return Ok(());
        }
        match self.item.as_deref() {
            None | Some("") => {
                return Err(format!(
                    "{:?} is a record, so it needs the name of its nodes, `item`",
                    self.name
                ));
            }
            Some("app" | "group") => {
                return Err(format!(
                    "{:?} names its nodes like pins' children, which `app` and `group` are",
                    self.name
                ));
            }
            Some(_) => (),
        }
        if self.fields.is_empty() {
            return Err(format!("{:?} is a record, so it needs fields", self.name));
        }
        for field in &self.fields {
            field.check_record()?;
            if field.r#type != ValueType::Record && field.default.is_some() {
                field.convert(&field.default_values()).map_err(|problem| {
                    format!(
                        "{:?}'s default for its field {:?} is wrong: it {problem}",
                        self.name, field.name
                    )
                })?;
            }
        }
        Ok(())
    }

    /// The values written for it in `values`, as bento shows them to clients.
    fn ipc_value(&self, values: &[TilingOption]) -> Option<LayoutEngineOptionValue> {
        let mut values = values.iter().filter_map(ipc_scalar);
        if self.is_list() {
            Some(LayoutEngineOptionValue::List(values.collect()))
        } else {
            values.next_back()
        }
    }
}

fn scalar_option(value: &LayoutEngineOptionValue) -> Option<TilingOption> {
    match value {
        LayoutEngineOptionValue::Boolean(value) => Some(TilingOption::Bool(*value)),
        LayoutEngineOptionValue::Number(value) => Some(TilingOption::Number(*value)),
        LayoutEngineOptionValue::String(value) => Some(TilingOption::String(value.clone())),
        LayoutEngineOptionValue::Gradient(value) => Some(TilingOption::Gradient(value.clone())),
        LayoutEngineOptionValue::Group(value) => Some(TilingOption::Group(value.clone())),
        LayoutEngineOptionValue::List(_) => None,
    }
}

fn ipc_scalar(value: &TilingOption) -> Option<LayoutEngineOptionValue> {
    Some(match value {
        TilingOption::Bool(value) => LayoutEngineOptionValue::Boolean(*value),
        TilingOption::Number(value) => LayoutEngineOptionValue::Number(*value),
        TilingOption::String(value) => LayoutEngineOptionValue::String(value.clone()),
        TilingOption::Gradient(value) => LayoutEngineOptionValue::Gradient(value.clone()),
        TilingOption::Pin(value) => LayoutEngineOptionValue::String(value.clone()),
        TilingOption::Group(value) => LayoutEngineOptionValue::Group(value.clone()),
        // Clients don't show records: what declares them changes them where it shows them.
        TilingOption::Record(_) => return None,
    })
}

/// Says in the log when `setting`, which `owner` declares, names a page that bento Settings
/// doesn't have, so it doesn't show there.
pub fn warn_unknown_page(owner: &str, setting: &SettingMeta) {
    if let Some(page) = &setting.page {
        if !niri_config::SETTINGS_PAGES.contains(&page.as_str()) {
            warn!(
                "{owner}'s setting {:?} names the page {page:?}, which bento Settings doesn't \
                 have, so it doesn't show there",
                setting.name
            );
        }
    }
}

/// Checks that the defaults a layout declares are values of the declared types, so that a layout
/// that loads can always be given them.
fn check_defaults(meta: &LayoutMeta) -> anyhow::Result<()> {
    let settings = meta
        .settings
        .iter()
        .map(|setting| (setting, "setting", true));
    let rules = meta
        .window_rules
        .iter()
        .map(|rule| (rule, "window rule", false));
    for setting in &meta.settings {
        warn_unknown_page(&meta.name, setting);
    }
    for (option, kind, required) in settings.chain(rules) {
        // Records are written as children, which only the shell's file reads.
        if option.r#type == ValueType::Record {
            return Err(anyhow!(
                "the layout engine's {kind} {:?} is a record, which only the shell's settings have",
                option.name
            ));
        }
        // A window rule property that has no default is unset for windows no rule sets it for.
        if option.default.is_none() && !required {
            continue;
        }
        if let Err(problem) = option.convert(&option.default_values()) {
            return Err(anyhow!(
                "the layout engine's default for its {kind} {:?} is wrong: it {problem}",
                option.name
            ));
        }
    }
    Ok(())
}

struct Engine {
    /// Config the engine was loaded for.
    config: Tiling,
    /// Layout that is running, which isn't the one in `config` when that one failed to load.
    layout: TilingLayout,
    /// Modification time of the layout file, to reload it when it changes.
    mtime: Option<SystemTime>,
    /// Source of the layout, to tell whether a reload changed anything.
    source: String,
    meta: LayoutMeta,
    /// Increases with every load; the instance of an older generation is gone.
    generation: u64,
    /// When the call that runs has to be done by, in [`get_thread_time`].
    deadline: Rc<Cell<Option<Duration>>>,
    // Field order matters: the functions have to go before the context and runtime.
    handle: Persistent<Function<'static>>,
    save_all: Persistent<Function<'static>>,
    exposed_state: Persistent<Function<'static>>,
    context: Context,
    _runtime: Runtime,
    /// State that the previous layout saved before it was unloaded, with its name.
    saved: Option<(String, serde_json::Value)>,
}

/// Lets the prelude's modules import each other, and nothing else import them.
struct PreludeResolver(BuiltinResolver);

impl Resolver for PreludeResolver {
    fn resolve<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        if !base.starts_with("bento:prelude/") {
            return Err(rquickjs::Error::new_resolving(base, name));
        }
        self.0.resolve(ctx, base, name, attributes)
    }
}

impl Engine {
    fn load(config: &Tiling, source: String, name: &str) -> anyhow::Result<Self> {
        let runtime = Runtime::new().context("error creating the JS runtime")?;
        runtime.set_memory_limit(MEMORY_LIMIT);
        runtime.set_max_stack_size(1024 * 1024);

        let mut resolver = BuiltinResolver::default();
        let mut loader = BuiltinLoader::default();
        for (module, source) in PRELUDE_MODULES {
            resolver.add_module(*module);
            loader.add_module(*module, *source);
        }
        runtime.set_loader(PreludeResolver(resolver), loader);

        let deadline: Rc<Cell<Option<Duration>>> = Rc::new(Cell::new(None));
        let deadline_ = deadline.clone();
        runtime.set_interrupt_handler(Some(Box::new(move || {
            deadline_
                .get()
                .is_some_and(|deadline| deadline < get_thread_time())
        })));

        let context = Context::full(&runtime).context("error creating the JS context")?;

        deadline.set(Some(get_thread_time() + CALL_TIME_LIMIT));
        let res = context.with(|ctx| -> anyhow::Result<_> {
            // Keeps bento waiting, as a busy machine does, for tests.
            #[cfg(test)]
            ctx.globals().set(
                "sleep",
                Function::new(ctx.clone(), |ms: u32| {
                    std::thread::sleep(Duration::from_millis(u64::from(ms)));
                })?,
            )?;

            let eval = |name: &str, source: &str| -> anyhow::Result<Object> {
                let module = Module::declare(ctx.clone(), name, source)
                    .catch(&ctx)
                    .map_err(|err| anyhow!("{err}"))?;
                let (module, promise) =
                    module.eval().catch(&ctx).map_err(|err| anyhow!("{err}"))?;
                promise
                    .finish::<()>()
                    .catch(&ctx)
                    .map_err(|err| anyhow!("{err}"))?;
                module.namespace().map_err(|err| anyhow!("{err}"))
            };

            let prelude =
                eval("bento:prelude/index.js", PRELUDE).context("error loading the prelude")?;
            let layout = eval(name, &source)?;

            // Groups made by the layout get their ids from bento, since bento makes groups too.
            let set_group_ids: Function = prelude.get("setGroupIdSource")?;
            set_group_ids
                .call::<_, ()>((Function::new(ctx.clone(), groups::next_id)?,))
                .catch(&ctx)
                .map_err(|err| anyhow!("{err}"))?;

            let load: Function = prelude.get("load")?;
            let meta: String = load
                .call((layout,))
                .catch(&ctx)
                .map_err(|err| anyhow!("{err}"))?;
            let meta: LayoutMeta = serde_json::from_str(&meta)
                .context("error reading the layout engine's metadata")?;
            check_defaults(&meta)?;
            // Binds name engine actions and bento's own the same way, so they can't share a name.
            if let Some(action) = meta.actions.iter().find(|a| is_native_action(&a.name)) {
                return Err(anyhow!(
                    "the layout engine's action {:?} has the name of one of bento's actions",
                    action.name
                ));
            }

            let handle: Function = prelude.get("handle")?;
            let save_all: Function = prelude.get("saveAll")?;
            let exposed_state: Function = prelude.get("exposedState")?;
            Ok((
                meta,
                Persistent::save(&ctx, handle),
                Persistent::save(&ctx, save_all),
                Persistent::save(&ctx, exposed_state),
            ))
        });
        deadline.set(None);
        let (meta, handle, save_all, exposed_state) = res?;

        let generation = GENERATION.get() + 1;
        GENERATION.set(generation);

        Ok(Self {
            config: config.clone(),
            layout: config.layout.clone(),
            mtime: file_mtime(config),
            source,
            meta,
            generation,
            deadline,
            handle,
            save_all,
            exposed_state,
            context,
            _runtime: runtime,
            saved: None,
        })
    }

    /// Calls one of the prelude's functions that take nothing and answer with JSON.
    fn call_json(
        &self,
        function: &Persistent<Function<'static>>,
    ) -> anyhow::Result<serde_json::Value> {
        self.deadline.set(Some(get_thread_time() + CALL_TIME_LIMIT));
        let res = self.context.with(|ctx| {
            let function = function.clone().restore(&ctx)?;
            function
                .call::<_, String>(())
                .catch(&ctx)
                .map_err(|err| anyhow!("{err}"))
        });
        self.deadline.set(None);
        serde_json::from_str(&res?).context("error reading the layout's answer")
    }

    /// Saves the layout's state, for the next instance of the same layout.
    fn save_state(&self) -> Option<(String, serde_json::Value)> {
        match self.call_json(&self.save_all) {
            Ok(state) => Some((self.meta.name.clone(), state)),
            Err(err) => {
                warn!("error saving layout engine state: {err:?}");
                None
            }
        }
    }

    fn call(&self, event: &str) -> anyhow::Result<String> {
        self.deadline.set(Some(get_thread_time() + CALL_TIME_LIMIT));
        let res = self.context.with(|ctx| {
            let handle = self.handle.clone().restore(&ctx)?;
            handle
                .call::<_, String>((event,))
                .catch(&ctx)
                .map_err(|err| anyhow!("{err}"))
        });
        self.deadline.set(None);
        res
    }
}

/// Modification time of the layout file in `config`, if it's a file.
fn file_mtime(config: &Tiling) -> Option<SystemTime> {
    match &config.layout {
        TilingLayout::BuiltIn(_) => None,
        TilingLayout::File(path) => std::fs::metadata(path).and_then(|m| m.modified()).ok(),
    }
}

/// Reads the source of the layout in `config`.
fn read_source(config: &Tiling) -> anyhow::Result<(String, String)> {
    match &config.layout {
        TilingLayout::BuiltIn(name) => {
            let (_, source) = BUILT_IN
                .iter()
                .find(|(built_in, _)| built_in == name)
                .ok_or_else(|| anyhow!("there's no built-in layout engine called {name:?}"))?;
            Ok((name.clone(), String::from(*source)))
        }
        TilingLayout::File(path) => {
            let source = std::fs::read_to_string(path)
                .with_context(|| format!("error reading {}", path.display()))?;
            Ok((path.display().to_string(), source))
        }
    }
}

/// Makes sure the engine runs the layout from `config`, loading it if it changed, and returns
/// the engine generation. The instance of the layout it replaces is gone: whoever keeps the
/// session's host creates it again when the generation changes.
///
/// If the layout fails to load, keeps the previous one, or falls back to a simple built-in one.
pub fn ensure_loaded(config: &Tiling) -> u64 {
    ENGINE.with_borrow_mut(|engine| {
        if let Some(engine) = engine.as_ref() {
            if engine.config == *config && engine.mtime == file_mtime(config) {
                return engine.generation;
            }
        }

        let loaded = read_source(config).and_then(|(name, source)| {
            if let Some(engine) = engine.as_ref() {
                if engine.source == source {
                    return Ok(None);
                }
            }
            Engine::load(config, source, &name).map(Some)
        });

        match loaded {
            Ok(Some(mut new)) => {
                LOAD_ERROR.set(None);
                if let Some(old) = engine.take() {
                    new.saved = old.save_state().or(old.saved);
                }
                info!("loaded layout engine {}", new.meta.name);
                *engine = Some(new);
            }
            Ok(None) => {
                LOAD_ERROR.set(None);
                // Same source: only the settings changed, which the host passes on.
                let engine = engine.as_mut().unwrap();
                engine.config = config.clone();
                engine.layout = config.layout.clone();
                engine.mtime = file_mtime(config);
            }
            Err(err) => {
                warn!("error loading layout engine: {err:?}");
                LOAD_ERROR.set(Some(format!("{err:?}")));
                if engine.is_none() {
                    let fallback = Tiling {
                        layout: TilingLayout::BuiltIn(String::from("fallback")),
                        ..Tiling::default()
                    };
                    let new = Engine::load(&fallback, String::from(FALLBACK), "fallback")
                        .expect("the fallback layout engine must load");
                    *engine = Some(Engine {
                        config: config.clone(),
                        ..new
                    });
                } else {
                    // Keep running the previous layout, but don't retry until something changes.
                    let engine = engine.as_mut().unwrap();
                    engine.config = config.clone();
                    engine.mtime = file_mtime(config);
                }
            }
        }

        engine.as_ref().unwrap().generation
    })
}

/// Runs the fallback layout instead of the current one, which failed while running. The failed
/// layout loads again once its file or the config changes.
pub fn fail(error: String) {
    warn!("{error}, using the fallback layout engine");
    LOAD_ERROR.set(Some(error));
    ENGINE.with_borrow_mut(|engine| {
        let Some(old) = engine.take() else {
            return;
        };
        let fallback = Tiling {
            layout: TilingLayout::BuiltIn(String::from("fallback")),
            ..Tiling::default()
        };
        let new = Engine::load(&fallback, String::from(FALLBACK), "fallback")
            .expect("the fallback layout engine must load");
        *engine = Some(Engine {
            config: old.config.clone(),
            mtime: old.mtime,
            ..new
        });
    });
}

/// The running layout's state, saved for the same layout in the next bento after a restart.
pub fn save_for_restart() -> Option<(String, serde_json::Value)> {
    ENGINE.with_borrow(|engine| engine.as_ref()?.save_state())
}

/// Loads the running layout again, as if its previous instance had saved `saved`: the windows
/// that are there come to it the way they do after a reload, which puts them back where `saved`
/// has them. A restart does this once it has carried the windows over.
pub fn reload_with_state(saved: (String, serde_json::Value)) {
    ENGINE.with_borrow_mut(|engine| {
        let Some(old) = engine.as_ref() else {
            return;
        };
        let config = old.config.clone();
        let loaded =
            read_source(&config).and_then(|(name, source)| Engine::load(&config, source, &name));
        match loaded {
            Ok(mut new) => {
                new.saved = Some(saved);
                *engine = Some(new);
            }
            Err(err) => warn!("error loading the layout engine again: {err:?}"),
        }
    });
}

/// Current engine generation, or 0 if no layout is loaded.
pub fn generation() -> u64 {
    ENGINE.with_borrow(|engine| engine.as_ref().map_or(0, |engine| engine.generation))
}

/// Name of the current layout, or an empty string if none is loaded.
pub fn name() -> String {
    ENGINE.with_borrow(|engine| {
        engine
            .as_ref()
            .map_or_else(String::new, |engine| engine.meta.name.clone())
    })
}

/// Whether bento's floating layer exists under the current layout.
pub fn floating_enabled() -> bool {
    ENGINE.with_borrow(|engine| engine.as_ref().is_none_or(|engine| engine.meta.floating))
}

/// Whether windows move freely under the current layout, see [`LayoutMeta::free_drag`].
pub fn free_drag_enabled() -> bool {
    ENGINE.with_borrow(|engine| engine.as_ref().is_some_and(|engine| engine.meta.free_drag))
}

/// Whether the current layout minimizes windows.
pub fn minimize_enabled() -> bool {
    ENGINE.with_borrow(|engine| engine.as_ref().is_some_and(|engine| engine.meta.minimize))
}

/// Metadata of the current layout.
pub fn meta() -> Option<LayoutMeta> {
    ENGINE.with_borrow(|engine| engine.as_ref().map(|engine| engine.meta.clone()))
}

/// The binds the running engine's actions have by default, from its declarations.
pub fn default_binds() -> Vec<niri_config::binds::Bind> {
    ENGINE.with_borrow(|engine| {
        let Some(engine) = engine.as_ref() else {
            return Vec::new();
        };
        niri_config::bind_set::declared_binds(
            &engine.meta.actions,
            niri_config::bind_set::engine_action,
        )
    })
}

/// Arguments that the running engine declares for action `name`.
pub fn action_args(name: &str) -> Option<Vec<LayoutEngineActionArg>> {
    ENGINE.with_borrow(|engine| Some(engine.as_ref()?.meta.action(name)?.args.clone()))
}

/// The current layout engine for IPC, with the setting values from `config`.
pub fn ipc_info(config: &Tiling) -> Option<niri_ipc::LayoutEngine> {
    ENGINE.with_borrow(|engine| {
        let engine = engine.as_ref()?;
        let meta = &engine.meta;

        let source = match &engine.layout {
            TilingLayout::BuiltIn(_) => LayoutEngineSource::BuiltIn {},
            TilingLayout::File(path) => LayoutEngineSource::File {
                path: path.display().to_string(),
            },
        };

        let settings = ipc_settings(&meta.settings, &config.settings);
        let window_rules = meta.window_rules.iter().map(|rule| LayoutEngineWindowRule {
            name: rule.name.clone(),
            r#type: rule.r#type.ipc(),
            list: rule.list,
            choices: rule.choices.clone(),
            default: rule.ipc_value(&rule.default_values()),
            description: rule.description.clone(),
        });

        Some(niri_ipc::LayoutEngine {
            name: meta.name.clone(),
            description: meta.description.clone(),
            source,
            floating: meta.floating,
            settings,
            window_rules: window_rules.collect(),
            actions: meta.actions.clone(),
            error: LOAD_ERROR.with_borrow(Clone::clone),
        })
    })
}

/// The values the config writes for `option` in the last of `layers` that sets it, if they fit its
/// type. In a list, the last one written wins. A layer that sets the setting to something that
/// doesn't fit leaves it to the layers before.
fn configured<'a>(
    layers: &[&'a EngineSettings],
    option: &SettingMeta,
) -> Option<&'a [TilingOption]> {
    layers.iter().rev().find_map(|settings| {
        let (_, values) = settings
            .iter()
            .rev()
            .find(|(name, _)| *name == option.name)?;
        option.convert(values).ok().map(|_| values.as_slice())
    })
}

/// Settings for the layout as JSON: every setting it declares, converted by its type, with the
/// default for the ones the config doesn't set or sets to something that doesn't fit.
pub fn settings_json(config: &Tiling) -> serde_json::Value {
    resolved_settings_json(&[&config.settings])
}

/// The settings of one workspace as JSON: the top-level settings with those that the engine's file
/// sets for the workspace's output and for the workspace by name on top, see
/// [`Tiling::setting_layers`].
pub fn workspace_settings_json(
    config: &Tiling,
    output: Option<&OutputName>,
    workspace: Option<&str>,
) -> serde_json::Value {
    resolved_settings_json(&config.setting_layers(output, workspace))
}

fn resolved_settings_json(layers: &[&EngineSettings]) -> serde_json::Value {
    ENGINE.with_borrow(|engine| match engine {
        Some(engine) => resolve_settings(&engine.meta.settings, layers),
        None => json!({}),
    })
}

/// `settings` as JSON, by name: each converted by its type from what the last of `layers` that
/// sets it to something that fits writes, or its default.
pub fn resolve_settings(settings: &[SettingMeta], layers: &[&EngineSettings]) -> serde_json::Value {
    let settings = settings.iter().map(|option| {
        let values = configured(layers, option)
            .map(<[TilingOption]>::to_vec)
            .unwrap_or_else(|| option.default_values());
        let value = option.convert(&values).unwrap_or(serde_json::Value::Null);
        (option.name.clone(), value)
    });
    serde_json::Value::Object(settings.collect())
}

/// `settings` as bento shows them to clients, with the values `values` writes for them.
pub fn ipc_settings(settings: &[SettingMeta], values: &EngineSettings) -> Vec<LayoutEngineOption> {
    let settings = settings.iter().map(|option| {
        // As the engine or the shell sees it: the last value wins, and one that doesn't fit the
        // type gives the default.
        let default = option.ipc_value(&option.default_values());
        let value = configured(&[values], option)
            .map(|values| option.ipc_value(values))
            .unwrap_or_else(|| default.clone());
        LayoutEngineOption {
            name: option.name.clone(),
            r#type: option.r#type.ipc(),
            list: option.is_list(),
            choices: option.choices.clone(),
            default,
            description: option.description.clone(),
            value,
            page: option.page.clone(),
            group: option.group.clone(),
        }
    });
    settings.collect()
}

/// The main config that an engine's file is read with, to check it on its own.
const CHECK_CONFIG: &str = "tiling {\n    layout \"bento\"\n}\n";

/// Writes `value` for the running layout's setting `name` in the top-level `settings {}` of its
/// file at `path`, as the layout asked with `setSetting`. A value of `null` or the default takes it
/// out. A value that doesn't fit, a file with an error, or a list whose value in the file doesn't
/// read, which reads as its default and would lose the rest, leaves the file as it is.
pub fn write_setting(path: &Path, name: &str, value: serde_json::Value) -> anyhow::Result<()> {
    let declared = ENGINE.with_borrow(|engine| {
        let engine = engine.as_ref()?;
        engine
            .meta
            .settings
            .iter()
            .find(|s| s.name == name)
            .cloned()
    });
    let declared = declared.ok_or_else(|| anyhow!("the layout declares no setting {name:?}"))?;
    let value: Option<LayoutEngineOptionValue> =
        serde_json::from_value(value).with_context(|| format!("{name:?} isn't a setting value"))?;
    let is_default = value.is_none() || value == declared.default;

    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err).with_context(|| format!("error reading {}", path.display())),
    };
    // What the file sets for it, read the way bento reads the file.
    let written = |text: &str| -> anyhow::Result<Option<Vec<TilingOption>>> {
        let config = niri_config::Config::parse_mem_with_engine(CHECK_CONFIG, text)
            .map_err(|_| anyhow!("the layout's file has an error, so it's left as it is"))?;
        let settings = config.tiling.settings;
        Ok(settings
            .into_iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v))
    };
    let before = written(&text)?;
    if declared.is_list() {
        if let Some(Err(problem)) = before.as_deref().map(|values| declared.convert(values)) {
            anyhow::bail!(
                "the setting {name:?} in the layout's file {problem}, so it's left as it is until \
                 that's fixed"
            );
        }
    }

    let mut doc = Document::parse(text.clone())?;
    let at = ["settings", name];
    if is_default {
        doc.remove(&at);
    } else if declared.r#type == ValueType::Pins {
        doc.set_with_children(&at, Vec::new(), &pin_children(&value));
    } else {
        doc.set_node(&at, option_values(&value), option_properties(&value));
    }
    let new = String::from(doc.text());
    if new == text {
        return Ok(());
    }
    if !is_default {
        let values = written(&new)?.unwrap_or_default();
        if let Err(problem) = declared.convert(&values) {
            anyhow::bail!("the layout's setting {name:?} {problem}");
        }
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, new).with_context(|| format!("error writing {}", path.display()))
}

/// The properties that the layout's window rules set for one window, as JSON, converted by the
/// types the layout declares for them. Properties that no rule sets, and ones the layout doesn't
/// declare, are left out.
pub fn rules_json(rules: &niri_config::EngineRules) -> serde_json::Value {
    ENGINE.with_borrow(|engine| {
        let Some(engine) = engine else {
            return json!({});
        };
        let properties = engine.meta.window_rules.iter().filter_map(|rule| {
            let values = rules.get(&rule.name)?;
            let value = rule.convert(values).ok()?;
            Some((rule.name.clone(), value))
        });
        serde_json::Value::Object(properties.collect())
    })
}

/// Sends an event to the layout and returns its answer.
pub fn call(event: &str) -> anyhow::Result<String> {
    ENGINE.with_borrow(|engine| {
        let engine = engine
            .as_ref()
            .ok_or_else(|| anyhow!("no layout engine is loaded"))?;
        engine.call(event)
    })
}

/// Takes the state that the previous layout saved, if the current layout is the one that saved it.
pub fn take_state() -> Option<serde_json::Value> {
    ENGINE.with_borrow_mut(|engine| {
        let engine = engine.as_mut()?;
        let (name, state) = engine.saved.take()?;
        (name == engine.meta.name).then_some(state)
    })
}

/// The state that the layout exposes with `bento.exposeState()`, which is `null` if it exposes
/// none.
pub fn exposed_state() -> anyhow::Result<serde_json::Value> {
    ENGINE.with_borrow(|engine| {
        let engine = engine
            .as_ref()
            .ok_or_else(|| anyhow!("no layout engine is loaded"))?;
        engine.call_json(&engine.exposed_state)
    })
}

/// Checks the layout engine in `config` and what the config asks of it: that the engine loads,
/// that the settings and window rule properties exist and have values of their types, and that
/// binds to the engine's actions name actions that the engine has, with arguments that fit.
pub fn check(config: &niri_config::Config) -> Result<(), Vec<String>> {
    ensure_loaded(&config.tiling);
    if let Some(err) = LOAD_ERROR.with_borrow(Clone::clone) {
        return Err(vec![format!("error loading the layout engine: {err}")]);
    }
    let Some(meta) = meta() else {
        return Err(vec![String::from("no layout engine is loaded")]);
    };

    let mut problems = Vec::new();
    let tiling = &config.tiling;
    check_settings(&meta, &tiling.settings, "", &mut problems);
    for scoped in &tiling.output_settings {
        let scope = format!(" of output {:?}", scoped.name);
        check_settings(&meta, &scoped.settings, &scope, &mut problems);
    }
    for scoped in &tiling.workspace_settings {
        let scope = format!(" of workspace {:?}", scoped.name);
        check_settings(&meta, &scoped.settings, &scope, &mut problems);
    }

    for rule in &config.tiling.window_rules {
        for (name, values) in &rule.properties.0 {
            match meta.window_rules.iter().find(|rule| rule.name == *name) {
                None => problems.push(format!(
                    "the {} layout engine has no window rule called {name:?}",
                    meta.name
                )),
                Some(property) => {
                    if let Err(problem) = property.convert(values) {
                        problems.push(format!("layout engine window rule {name:?} {problem}"));
                    }
                }
            }
        }
    }

    for bind in &config.binds.0 {
        for action in [bind.press_action(), bind.release_action()] {
            if let Some(niri_config::Action::LayoutAction(name, args, _)) = action {
                match meta.action(name) {
                    None => problems.push(format!(
                        "the {} layout engine has no action called {name:?}",
                        meta.name
                    )),
                    Some(action) => check_args(action, args, &mut problems),
                }
            }
        }
    }

    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems)
    }
}

/// Checks that `settings` are settings of the layout, with values of their types. `scope` says
/// whose they are, for the messages.
fn check_settings(
    meta: &LayoutMeta,
    settings: &EngineSettings,
    scope: &str,
    problems: &mut Vec<String>,
) {
    for (name, values) in settings {
        match meta.settings.iter().find(|option| option.name == *name) {
            None => problems.push(format!(
                "the {} layout engine has no setting called {name:?}{scope}",
                meta.name
            )),
            Some(option) => {
                if let Err(problem) = option.convert(values) {
                    problems.push(format!("layout engine setting {name:?}{scope} {problem}"));
                }
            }
        }
    }
}

/// Checks a bind's arguments for `action` against the ones it declares.
fn check_args(action: &LayoutEngineAction, args: &[TilingOption], problems: &mut Vec<String>) {
    let name = &action.name;
    let declared = &action.args;
    if args.len() > declared.len() {
        let takes = match declared.len() {
            0 => String::from("no arguments"),
            1 => String::from("one argument"),
            n => format!("up to {n} arguments"),
        };
        problems.push(format!("action {name:?} takes {takes}, not {}", args.len()));
    }
    for (i, arg) in declared.iter().enumerate() {
        let Some(r#type) = arg.r#type else {
            continue;
        };
        let Some(value) = args.get(i) else {
            if arg.default.is_none() && !arg.optional {
                problems.push(format!("action {name:?} needs its {:?} argument", arg.name));
            }
            continue;
        };
        let expected = match (r#type, value) {
            (LayoutEngineActionArgType::Boolean, TilingOption::Bool(_))
            | (LayoutEngineActionArgType::Number, TilingOption::Number(_))
            | (LayoutEngineActionArgType::String, TilingOption::String(_)) => continue,
            (LayoutEngineActionArgType::Choice, TilingOption::String(value))
                if arg.choices.contains(value) =>
            {
                continue
            }
            (LayoutEngineActionArgType::Size, value) if size_arg(value).is_some() => continue,
            (
                LayoutEngineActionArgType::Workspace,
                TilingOption::Number(_) | TilingOption::String(_),
            )
            | (LayoutEngineActionArgType::Monitor, TilingOption::String(_)) => continue,
            (LayoutEngineActionArgType::Boolean, _) => String::from("true or false"),
            (LayoutEngineActionArgType::Number, _) => String::from("a number"),
            (LayoutEngineActionArgType::String, _) => String::from("a string"),
            (LayoutEngineActionArgType::Choice, _) => format!("one of {:?}", arg.choices),
            (LayoutEngineActionArgType::Size, _) => String::from(r#"a size, like "50%" or "+10%""#),
            (LayoutEngineActionArgType::Workspace, _) => {
                String::from("a workspace, by its index or its name")
            }
            (LayoutEngineActionArgType::Monitor, _) => {
                String::from(r#"a monitor's name, like "DP-2""#)
            }
            // Only bento's own actions have these, and the config parser checks them.
            (LayoutEngineActionArgType::Command, _) => continue,
        };
        problems.push(format!(
            "the {:?} argument of action {name:?} must be {expected}",
            arg.name
        ));
    }
}

#[cfg(test)]
mod tests {
    use niri_ipc::LayoutEngineGradient;
    use serde_json::json;

    use super::*;

    fn option(r#type: &str, list: bool) -> SettingMeta {
        serde_json::from_value(json!({
            "name": "x",
            "type": r#type,
            "list": list,
            "default": null,
            "description": null,
        }))
        .unwrap()
    }

    fn string(value: &str) -> TilingOption {
        TilingOption::String(value.to_owned())
    }

    fn gradient(from: &str, to: &str) -> LayoutEngineGradient {
        LayoutEngineGradient {
            from: from.to_owned(),
            to: to.to_owned(),
            angle: None,
            relative_to: None,
            color_space: None,
        }
    }

    #[test]
    fn colors_are_hex_strings() {
        let color = option("color", false);
        assert_eq!(color.convert(&[string("#80c8ff")]), Ok(json!("#80c8ff")));
        assert_eq!(color.convert(&[string("#fff")]), Ok(json!("#fff")));
        assert_eq!(
            color.convert(&[string("#00000080")]),
            Ok(json!("#00000080"))
        );

        for bad in [string("red"), string("#ff"), TilingOption::Number(1.)] {
            assert!(
                color.convert(std::slice::from_ref(&bad)).is_err(),
                "{bad:?}"
            );
        }
        // A colour is always set.
        assert!(color.convert(&[]).is_err());
    }

    #[test]
    fn gradients_reach_the_engine_as_written() {
        let option = option("gradient", false);
        let written = LayoutEngineGradient {
            angle: Some(45.),
            relative_to: Some(String::from("view")),
            color_space: Some(String::from("oklch shorter hue")),
            ..gradient("#80c8ff", "#c7ff7f")
        };
        assert_eq!(
            option.convert(&[TilingOption::Gradient(written)]),
            Ok(json!({
                "from": "#80c8ff",
                "to": "#c7ff7f",
                "angle": 45.0,
                "relativeTo": "view",
                "in": "oklch shorter hue",
            }))
        );

        // What isn't written stays out, for the engine to default.
        let plain = TilingOption::Gradient(gradient("#000", "#fff"));
        assert_eq!(
            option.convert(&[plain]),
            Ok(json!({ "from": "#000", "to": "#fff" }))
        );

        // Left out, there is none.
        assert_eq!(option.convert(&[]), Ok(serde_json::Value::Null));
    }

    #[test]
    fn bad_gradients_are_refused() {
        let option = option("gradient", false);
        let bad = LayoutEngineGradient {
            relative_to: Some(String::from("window")),
            ..gradient("#000", "#fff")
        };
        for value in [
            TilingOption::Gradient(gradient("red", "#fff")),
            TilingOption::Gradient(bad),
            string("#000"),
            TilingOption::Bool(true),
        ] {
            assert!(
                option.convert(std::slice::from_ref(&value)).is_err(),
                "{value:?}"
            );
        }
    }

    #[test]
    fn sizes_and_gradients_without_a_value_are_null_and_others_need_one() {
        for r#type in ["size", "gradient"] {
            assert_eq!(
                option(r#type, false).convert(&[]),
                Ok(serde_json::Value::Null)
            );
        }
        for r#type in ["boolean", "number", "string", "color"] {
            assert!(option(r#type, false).convert(&[]).is_err(), "{type}");
        }
    }

    #[test]
    fn lists_of_colours_convert_each_one() {
        let colors = option("color", true);
        assert_eq!(
            colors.convert(&[string("#000"), string("#ffffff")]),
            Ok(json!(["#000", "#ffffff"]))
        );
        assert!(colors.convert(&[string("#000"), string("white")]).is_err());
    }

    #[test]
    fn later_layers_win_per_option() {
        let option = option("number", false);
        let number = |value: f64| vec![TilingOption::Number(value)];
        let top: EngineSettings = vec![(String::from("x"), number(1.))];
        let output: EngineSettings = vec![(String::from("x"), number(2.))];
        let unrelated: EngineSettings = vec![(String::from("y"), number(3.))];
        let wrong: EngineSettings = vec![(String::from("x"), vec![string("two")])];

        let layers = [&top, &output, &unrelated];
        assert_eq!(configured(&layers, &option), Some(&number(2.)[..]));
        assert_eq!(configured(&layers[..1], &option), Some(&number(1.)[..]));
        // A layer with a value of the wrong type leaves the setting to the ones before it.
        let layers = [&top, &output, &wrong];
        assert_eq!(configured(&layers, &option), Some(&number(2.)[..]));
        assert_eq!(configured(&[&unrelated], &option), None);
        // In a layer, the last one written wins.
        let twice: EngineSettings = vec![
            (String::from("x"), number(4.)),
            (String::from("x"), number(5.)),
        ];
        assert_eq!(configured(&[&twice], &option), Some(&number(5.)[..]));
    }
}
