use std::cell::RefCell;
use std::cmp::max;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::iter::zip;
use std::rc::Rc;

use niri_config::actions::native_name;
use niri_config::bind_set::{declarer, Declarer};
use niri_config::{Action, Bind, Key, ModKey, Modifiers, Trigger};
use niri_ipc::LayoutEngineAction;
use pangocairo::cairo::{self, ImageSurface};
use pangocairo::pango::{AttrColor, AttrInt, AttrList, AttrString, FontDescription, Weight};
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::input::keyboard::xkb::keysym_get_name;
use smithay::output::{Output, WeakOutput};
use smithay::reexports::gbm::Format as Fourcc;
use smithay::utils::{Scale, Transform};

use crate::render_helpers::primary_gpu_texture::PrimaryGpuTextureRenderElement;
use crate::render_helpers::renderer::NiriRenderer;
use crate::render_helpers::texture::{TextureBuffer, TextureRenderElement};
use crate::utils::{output_size, to_physical_precise_round};

const PADDING: i32 = 8;
// const MARGIN: i32 = PADDING * 2;
const FONT: &str = "sans 14px";
const BORDER: i32 = 4;
const LINE_INTERVAL: i32 = 2;
const TITLE: &str = "Important Hotkeys";

/// The actions bento, the engine and the shell declare, in the order they're declared.
pub type DeclaredActions = Vec<(Declarer, LayoutEngineAction)>;

pub struct HotkeyOverlay {
    is_open: bool,
    /// The binds in use, the user's and every declarer's defaults, as it was last shown with.
    binds: Vec<Bind>,
    /// What the actions in `binds` are declared as: their descriptions, and which are important.
    declared: Rc<DeclaredActions>,
    mod_key: ModKey,
    buffers: RefCell<HashMap<WeakOutput, RenderedOverlay>>,
}

pub struct RenderedOverlay {
    buffer: Option<TextureBuffer<GlesTexture>>,
}

impl HotkeyOverlay {
    pub fn new(mod_key: ModKey) -> Self {
        Self {
            is_open: false,
            binds: Vec::new(),
            declared: Rc::default(),
            mod_key,
            buffers: RefCell::new(HashMap::new()),
        }
    }

    /// Shows it, for `binds`, the binds in use, with the actions `declared`.
    pub fn show(&mut self, binds: Vec<Bind>, declared: Rc<DeclaredActions>) -> bool {
        if self.binds != binds || self.declared != declared {
            self.binds = binds;
            self.declared = declared;
            self.buffers.borrow_mut().clear();
        }
        if !self.is_open {
            self.is_open = true;
            true
        } else {
            false
        }
    }

    /// Shows `binds`, the binds in use now, if it's open and they changed, as when it opened at
    /// startup before the engine and the shell declared theirs. Returns whether it changed.
    pub fn update(&mut self, binds: Vec<Bind>, declared: Rc<DeclaredActions>) -> bool {
        if !self.is_open || (self.binds == binds && self.declared == declared) {
            return false;
        }
        self.binds = binds;
        self.declared = declared;
        self.buffers.borrow_mut().clear();
        true
    }

    pub fn hide(&mut self) -> bool {
        if self.is_open {
            self.is_open = false;
            true
        } else {
            false
        }
    }

    pub fn is_open(&self) -> bool {
        self.is_open
    }

    /// The binds it shows.
    pub fn binds(&self) -> &[Bind] {
        &self.binds
    }

    pub fn on_hotkey_config_updated(&mut self, mod_key: ModKey) {
        self.mod_key = mod_key;
        self.buffers.borrow_mut().clear();
    }

    pub fn render<R: NiriRenderer>(
        &self,
        renderer: &mut R,
        output: &Output,
    ) -> Option<PrimaryGpuTextureRenderElement> {
        if !self.is_open {
            return None;
        }

        let scale = output.current_scale().fractional_scale();
        let output_size = output_size(output);

        let mut buffers = self.buffers.borrow_mut();
        buffers.retain(|output, _| output.is_alive());

        // FIXME: should probably use the working area rather than view size.
        let weak = output.downgrade();
        if let Some(rendered) = buffers.get(&weak) {
            if let Some(buffer) = &rendered.buffer {
                if buffer.texture_scale() != Scale::from(scale) {
                    buffers.remove(&weak);
                }
            }
        }

        let rendered = buffers.entry(weak).or_insert_with(|| {
            let renderer = renderer.as_gles_renderer();
            render(renderer, &self.binds, &self.declared, self.mod_key, scale)
                .unwrap_or_else(|_| RenderedOverlay { buffer: None })
        });
        let buffer = rendered.buffer.as_ref()?;

        let size = buffer.logical_size();
        let location = (output_size.to_f64().to_point() - size.to_point()).downscale(2.);
        let mut location = location.to_physical_precise_round(scale).to_logical(scale);
        location.x = f64::max(0., location.x);
        location.y = f64::max(0., location.y);

        let elem = TextureRenderElement::from_texture_buffer(
            buffer.clone(),
            location,
            0.9,
            None,
            None,
            Kind::Unspecified,
        );

        Some(PrimaryGpuTextureRenderElement(elem))
    }

    pub fn a11y_text(&self) -> String {
        let actions = collect_actions(&self.binds, &self.declared);

        let mut buf = String::new();
        writeln!(&mut buf, "{TITLE}").unwrap();

        for action in actions {
            let Some((key, action)) = format_bind(&self.binds, action, &self.declared) else {
                continue;
            };

            let key = key_name(true, self.mod_key, &key);

            let action = match pango::parse_markup(&action, '\0') {
                Ok((_attrs, text, _accel)) => text,
                Err(_) => action.into(),
            };

            writeln!(&mut buf, "{key} {action}").unwrap();
        }

        buf
    }
}

/// Returns the actions that a bind triggers.
fn bind_actions(bind: &Bind) -> impl Iterator<Item = &Action> {
    bind.press_action().into_iter().chain(bind.release_action())
}

/// Whether the bind triggers the action, on press or on release.
fn bind_triggers(bind: &Bind, action: &Action) -> bool {
    bind.press_action() == Some(action) || bind.release_action() == Some(action)
}

/// The key and the title an action shows with, if it's bound and its binds don't hide it.
fn format_bind(
    binds: &[Bind],
    action: &Action,
    declared: &DeclaredActions,
) -> Option<(Key, String)> {
    let mut bind_with_non_null = None;
    let mut bind_with_custom_title = None;
    let mut found_null_title = false;

    for bind in binds {
        if !bind_triggers(bind, action) {
            continue;
        }

        match &bind.hotkey_overlay_title {
            Some(Some(_)) => {
                bind_with_custom_title.get_or_insert(bind);
            }
            Some(None) => {
                found_null_title = true;
            }
            None => {
                bind_with_non_null.get_or_insert(bind);
            }
        }
    }

    if bind_with_custom_title.is_none() && found_null_title {
        return None;
    }

    let bind = bind_with_custom_title.or(bind_with_non_null)?;
    let title = match &bind.hotkey_overlay_title {
        Some(Some(custom)) => custom.clone(),
        _ => action_name(action, declared),
    };

    Some((bind.key, title))
}

/// The actions to show, all of them bound: the ones their declarers say are important, then the
/// ones with a title of their own, then the programs.
fn collect_actions<'a>(binds: &'a [Bind], declared: &DeclaredActions) -> Vec<&'a Action> {
    let mut actions: Vec<&Action> = Vec::new();

    // One for each name: an action bound with several arguments, like one for each workspace,
    // shows its first bind.
    for (by, important) in declared.iter().filter(|(_, action)| action.important) {
        let bound = binds
            .iter()
            .flat_map(bind_actions)
            .find(|action| declarer(action) == *by && declared_name(action) == important.name);
        actions.extend(bound);
    }

    // Add actions with a custom hotkey-overlay-title.
    for bind in binds {
        if matches!(bind.hotkey_overlay_title, Some(Some(_))) {
            // Avoid duplicate actions.
            if let Some(action) = bind_actions(bind).next() {
                if !actions.contains(&action) {
                    actions.push(action);
                }
            }
        }
    }

    // Add the spawn actions.
    for action in binds.iter().filter_map(|bind| {
        // Includes the trigger's implied modifier.
        let modifiers = bind.key.modifiers;

        // Only show binds with Mod or Super to filter out stuff like volume up/down.
        // Also filter out wheel and touchpad scroll binds.
        if bind.key.trigger.is_keyboard()
            && modifiers.intersects(Modifiers::COMPOSITOR | Modifiers::SUPER)
        {
            bind_actions(bind)
                .find(|action| matches!(action, Action::Spawn(_) | Action::SpawnSh(_)))
        } else {
            None
        }
    }) {
        // We only show one bind for each action, so we need to deduplicate the Spawn actions.
        if !actions.contains(&action) {
            actions.push(action);
        }
    }

    actions
}

fn render(
    renderer: &mut GlesRenderer,
    binds: &[Bind],
    declared: &DeclaredActions,
    mod_key: ModKey,
    scale: f64,
) -> anyhow::Result<RenderedOverlay> {
    let _span = tracy_client::span!("hotkey_overlay::render");

    // let margin = MARGIN * scale;
    // FIXME: if it doesn't fit, try splitting in two columns or something.
    // let mut target_size = output_size;
    // target_size.w -= margin * 2;
    // target_size.h -= margin * 2;
    // anyhow::ensure!(target_size.w > 0 && target_size.h > 0);

    let strings = collect_actions(binds, declared)
        .into_iter()
        .filter_map(|action| format_bind(binds, action, declared))
        .map(|(key, action)| (format!(" {} ", key_name(false, mod_key, &key)), action))
        .collect::<Vec<_>>();

    let surface = draw(&strings, scale)?;
    let (width, height) = (surface.width(), surface.height());
    let data = surface.take_data().unwrap();
    let buffer = TextureBuffer::from_memory(
        renderer,
        &data,
        Fourcc::Argb8888,
        (width, height),
        false,
        scale,
        Transform::Normal,
        Vec::new(),
    )?;

    Ok(RenderedOverlay {
        buffer: Some(buffer),
    })
}

/// Draws the overlay with a row for each of `strings`, its key and what it does.
fn draw(strings: &[(String, String)], scale: f64) -> anyhow::Result<ImageSurface> {
    let padding: i32 = to_physical_precise_round(scale, PADDING);
    let line_interval: i32 = to_physical_precise_round(scale, LINE_INTERVAL);

    let mut font = FontDescription::from_string(FONT);
    font.set_absolute_size(to_physical_precise_round(scale, font.size()));

    let surface = ImageSurface::create(cairo::Format::ARgb32, 0, 0)?;
    let cr = cairo::Context::new(&surface)?;
    let layout = pangocairo::functions::create_layout(&cr);
    layout.context().set_round_glyph_positions(false);
    layout.set_font_description(Some(&font));

    let bold = AttrList::new();
    bold.insert(AttrInt::new_weight(Weight::Bold));
    layout.set_attributes(Some(&bold));
    layout.set_text(TITLE);
    let title_size = layout.pixel_size();

    let attrs = AttrList::new();
    attrs.insert(AttrString::new_family("Monospace"));
    attrs.insert(AttrColor::new_background(12000, 12000, 12000));

    layout.set_attributes(Some(&attrs));
    let key_sizes = strings
        .iter()
        .map(|(key, _)| {
            layout.set_text(key);
            layout.pixel_size()
        })
        .collect::<Vec<_>>();

    layout.set_attributes(None);
    let action_sizes = strings
        .iter()
        .map(|(_, action)| {
            layout.set_markup(action);
            layout.pixel_size()
        })
        .collect::<Vec<_>>();

    // With nothing important bound there are no rows, only the title.
    let key_width = key_sizes.iter().map(|(w, _)| *w).max().unwrap_or(0);
    let action_width = action_sizes.iter().map(|(w, _)| *w).max().unwrap_or(0);
    let mut width = max(key_width + padding + action_width, title_size.0);

    let mut height = zip(&key_sizes, &action_sizes)
        .map(|((_, key_h), (_, act_h))| max(key_h, act_h))
        .sum::<i32>()
        + key_sizes.len().saturating_sub(1) as i32 * line_interval
        + title_size.1
        + padding;

    width += padding * 2;
    height += padding * 2;

    let surface = ImageSurface::create(cairo::Format::ARgb32, width, height)?;
    let cr = cairo::Context::new(&surface)?;
    cr.set_source_rgb(0.1, 0.1, 0.1);
    cr.paint()?;

    cr.move_to(padding.into(), padding.into());
    let layout = pangocairo::functions::create_layout(&cr);
    layout.context().set_round_glyph_positions(false);
    layout.set_font_description(Some(&font));

    cr.set_source_rgb(1., 1., 1.);

    cr.move_to(((width - title_size.0) / 2).into(), padding.into());
    layout.set_attributes(Some(&bold));
    layout.set_text(TITLE);
    pangocairo::functions::show_layout(&cr, &layout);

    cr.move_to(padding.into(), (padding + title_size.1 + padding).into());

    for ((key, action), ((_, key_h), (_, act_h))) in zip(strings, zip(&key_sizes, &action_sizes)) {
        layout.set_attributes(Some(&attrs));
        layout.set_text(key);
        pangocairo::functions::show_layout(&cr, &layout);

        cr.rel_move_to((key_width + padding).into(), 0.);

        let (attrs, text) = match pango::parse_markup(action, '\0') {
            Ok((attrs, text, _accel)) => (Some(attrs), text),
            Err(err) => {
                warn!("error parsing markup for key {key}: {err}");
                (None, action.into())
            }
        };

        layout.set_attributes(attrs.as_ref());
        layout.set_text(&text);
        pangocairo::functions::show_layout(&cr, &layout);

        cr.rel_move_to(
            (-(key_width + padding)).into(),
            (max(key_h, act_h) + line_interval).into(),
        );
    }

    cr.move_to(0., 0.);
    cr.line_to(width.into(), 0.);
    cr.line_to(width.into(), height.into());
    cr.line_to(0., height.into());
    cr.line_to(0., 0.);
    cr.set_source_rgb(0.5, 0.8, 1.0);
    // Keep the border width even to avoid blurry edges.
    cr.set_line_width((f64::from(BORDER) / 2. * scale).round() * 2.);
    cr.stroke()?;
    drop(cr);

    Ok(surface)
}

/// The name `action` is declared by, by whoever declares it.
fn declared_name(action: &Action) -> String {
    match action {
        Action::LayoutAction(name, _, _) | Action::ShellAction(name, _) => name.clone(),
        action => native_name(action),
    }
}

fn action_name(action: &Action, declared: &DeclaredActions) -> String {
    match action {
        Action::Spawn(args) => format!(
            "Spawn <span face='monospace' bgcolor='#000000'>{}</span>",
            args.first().unwrap_or(&String::new())
        ),
        Action::SpawnSh(command) => format!(
            "Spawn <span face='monospace' bgcolor='#000000'>{}</span>",
            // Fairly crude but should get the job done in most cases.
            command.split_ascii_whitespace().next().unwrap_or("")
        ),
        // What its declarer says it does, or else its name.
        action => {
            let name = declared_name(action);
            let description = declared
                .iter()
                .find(|(by, declared)| *by == declarer(action) && declared.name == name)
                .and_then(|(_, declared)| declared.description.as_deref());
            pango::glib::markup_escape_text(description.map_or(&name, first_sentence)).into()
        }
    }
}

/// The first sentence of an action's description, without its full stop: the sentences after it
/// go into detail, which is too long for a row.
fn first_sentence(description: &str) -> &str {
    let first = description.split(". ").next().unwrap_or(description);
    first.trim_end_matches('.')
}

/// The key as people read it, like `Super + Shift + T`.
pub fn key_name(screen_reader: bool, mod_key: ModKey, key: &Key) -> String {
    let mut name = String::new();

    // Do not show modifiers implied by the trigger.
    let mut implied = key.trigger.implied_modifier();
    // Spellings of the mod key also imply the compositor modifier (e.g. Mod+Super_L).
    let mod_modifiers = Modifiers::COMPOSITOR | mod_key.to_modifiers();
    if implied.intersects(mod_modifiers) {
        implied |= mod_modifiers;
    }
    let modifiers = key.modifiers & !implied;

    let has_comp_mod = modifiers.contains(Modifiers::COMPOSITOR);

    let mod_key_pretty = modifier_name(mod_key);

    // Compositor mod goes first.
    if has_comp_mod {
        name.push_str(mod_key_pretty);
        name.push_str(" + ");
    }

    if modifiers.contains(Modifiers::SUPER) && !(has_comp_mod && mod_key == ModKey::Super) {
        name.push_str("Super + ");
    }
    if modifiers.contains(Modifiers::CTRL) && !(has_comp_mod && mod_key == ModKey::Ctrl) {
        name.push_str("Ctrl + ");
    }
    if modifiers.contains(Modifiers::SHIFT) && !(has_comp_mod && mod_key == ModKey::Shift) {
        name.push_str("Shift + ");
    }
    if modifiers.contains(Modifiers::ALT) && !(has_comp_mod && mod_key == ModKey::Alt) {
        name.push_str("Alt + ");
    }
    if modifiers.contains(Modifiers::ISO_LEVEL3_SHIFT)
        && !(has_comp_mod && mod_key == ModKey::IsoLevel3Shift)
    {
        name.push_str("Mod5 + ");
    }
    if modifiers.contains(Modifiers::ISO_LEVEL5_SHIFT)
        && !(has_comp_mod && mod_key == ModKey::IsoLevel5Shift)
    {
        name.push_str("Mod3 + ");
    }

    let pretty = match key.trigger {
        Trigger::Keysym(keysym) => prettify_keysym_name(screen_reader, &keysym_get_name(keysym)),
        Trigger::CompositorMod => mod_key_pretty.into(),
        Trigger::Modifier(modifier) => modifier_name(modifier).into(),
        Trigger::MouseLeft => String::from("Mouse Left"),
        Trigger::MouseRight => String::from("Mouse Right"),
        Trigger::MouseMiddle => String::from("Mouse Middle"),
        Trigger::MouseBack => String::from("Mouse Back"),
        Trigger::MouseForward => String::from("Mouse Forward"),
        Trigger::WheelScrollDown => String::from("Wheel Scroll Down"),
        Trigger::WheelScrollUp => String::from("Wheel Scroll Up"),
        Trigger::WheelScrollLeft => String::from("Wheel Scroll Left"),
        Trigger::WheelScrollRight => String::from("Wheel Scroll Right"),
        Trigger::TouchpadScrollDown => String::from("Touchpad Scroll Down"),
        Trigger::TouchpadScrollUp => String::from("Touchpad Scroll Up"),
        Trigger::TouchpadScrollLeft => String::from("Touchpad Scroll Left"),
        Trigger::TouchpadScrollRight => String::from("Touchpad Scroll Right"),
        Trigger::TabletStylusButton1 => String::from("Tablet Stylus Button 1"),
        Trigger::TabletStylusButton2 => String::from("Tablet Stylus Button 2"),
        Trigger::TabletStylusButton3 => String::from("Tablet Stylus Button 3"),
    };
    name.push_str(&pretty);

    name
}

fn modifier_name(modifier: ModKey) -> &'static str {
    match modifier {
        ModKey::Super => "Super",
        ModKey::Alt => "Alt",
        ModKey::Shift => "Shift",
        ModKey::Ctrl => "Ctrl",
        ModKey::IsoLevel3Shift => "Mod5",
        ModKey::IsoLevel5Shift => "Mod3",
    }
}

fn prettify_keysym_name(screen_reader: bool, name: &str) -> String {
    let name = if screen_reader {
        name
    } else {
        match name {
            "slash" => "/",
            "comma" => ",",
            "period" => ".",
            "minus" => "-",
            "equal" => "=",
            "grave" => "`",
            "bracketleft" => "[",
            "bracketright" => "]",
            "adiaeresis" => "Ä",
            "ediaeresis" => "Ë",
            "idiaeresis" => "Ï",
            "odiaeresis" => "Ö",
            "udiaeresis" => "Ü",
            "ydiaeresis" => "Ÿ",
            "wdiaeresis" => "Ẅ",
            _ => name,
        }
    };

    let name = match name {
        "Next" => "Page Down",
        "Prior" => "Page Up",
        "Print" => "PrtSc",
        "Return" => "Enter",
        "space" => "Space",
        _ => name,
    };

    if name.len() == 1 && name.is_ascii() {
        name.to_ascii_uppercase()
    } else {
        name.into()
    }
}

#[cfg(test)]
mod tests {
    use insta::assert_snapshot;
    use niri_config::actions::native_actions;
    use niri_config::bind_set::default_bind;
    use niri_config::{Config, TilingOption};

    use super::*;

    /// bento's own actions, as it declares them.
    fn native() -> DeclaredActions {
        let actions = native_actions().into_iter();
        actions.map(|action| (Declarer::Bento, action)).collect()
    }

    fn declared(
        by: Declarer,
        name: &str,
        description: Option<&str>,
        important: bool,
    ) -> (Declarer, LayoutEngineAction) {
        let action = LayoutEngineAction {
            name: String::from(name),
            description: description.map(String::from),
            args: Vec::new(),
            binds: Vec::new(),
            important,
        };
        (by, action)
    }

    /// The overlay's rows, as `key: title`.
    fn rows(binds: &[Bind], declared: &DeclaredActions) -> Vec<String> {
        collect_actions(binds, declared)
            .into_iter()
            .filter_map(|action| format_bind(binds, action, declared))
            .map(|(key, title)| format!("{}: {title}", key_name(false, ModKey::Super, &key)))
            .collect()
    }

    #[track_caller]
    fn check(config: &str, action: Action) -> String {
        let config = Config::parse_mem(config).unwrap();
        if let Some((key, title)) = format_bind(&config.binds.0, &action, &native()) {
            let key = key_name(false, ModKey::Super, &key);
            format!(" {key} : {title}")
        } else {
            String::from("None")
        }
    }

    #[test]
    fn test_format_bind() {
        // Not bound.
        assert_snapshot!(check("", Action::Screenshot(true, None)), @"None");

        // Bare modifier binds.
        assert_snapshot!(
            check(
                r#"binds {
                    Alt { close-window; }
                }"#,
                Action::CloseWindow,
            ),
            @" Alt : Close the focused window"
        );
        assert_snapshot!(
            check(
                r#"binds {
                    Ctrl { close-window; }
                    Shift { close-window; }
                }"#,
                Action::CloseWindow,
            ),
            @" Ctrl : Close the focused window"
        );
        assert_snapshot!(
            check(
                r#"binds {
                    Mod5 { close-window; }
                    Mod3 { close-window; }
                }"#,
                Action::CloseWindow,
            ),
            @" Mod5 : Close the focused window"
        );
        assert_snapshot!(
            check(
                r#"binds {
                    Super { close-window; }
                }"#,
                Action::CloseWindow,
            ),
            @" Super : Close the focused window"
        );

        // Modifier + modifier binds: a held modifier key with another modifier key as the trigger.
        assert_snapshot!(
            check(
                r#"binds {
                    Ctrl+Alt_L { close-window; }
                }"#,
                Action::CloseWindow,
            ),
            @" Ctrl + Alt_L : Close the focused window"
        );
        assert_snapshot!(
            check(
                r#"binds {
                    Alt+Ctrl { close-window; }
                }"#,
                Action::CloseWindow,
            ),
            @" Alt + Ctrl : Close the focused window"
        );

        // A Ctrl keysym names only one side of the keyboard, so it keeps its exact name instead of
        // being shortened to `Ctrl`.
        assert_snapshot!(
            check(
                r#"binds {
                    Control_L { close-window; }
                }"#,
                Action::CloseWindow,
            ),
            @" Control_L : Close the focused window"
        );
        assert_snapshot!(
            check(
                r#"binds {
                    Mod+Control_R { close-window; }
                }"#,
                Action::CloseWindow,
            ),
            @" Super + Control_R : Close the focused window"
        );

        // A release bind is shown too.
        assert_snapshot!(
            check(
                r#"binds {
                    Mod {
                        release { toggle-overview; }
                    }
                }"#,
                Action::ToggleOverview,
            ),
            @" Super : Open or close the overview"
        );

        // Same for the release action of a bind with both actions.
        assert_snapshot!(
            check(
                r#"binds {
                    Mod+Shift+Q {
                        press { close-window; }
                        release { toggle-overview; }
                    }
                }"#,
                Action::ToggleOverview,
            ),
            @" Super + Shift + Q : Open or close the overview"
        );

        // Bound with a default title.
        assert_snapshot!(
            check(
                r#"binds {
                    Mod+P { screenshot; }
                }"#,
                Action::Screenshot(true, None),
            ),
            @" Super + P : Take a screenshot with the screenshot tool set on System"
        );

        // Custom title.
        assert_snapshot!(
            check(
                r#"binds {
                    Mod+P hotkey-overlay-title="Hello" { screenshot; }
                }"#,
                Action::Screenshot(true, None),
            ),
            @" Super + P : Hello"
        );

        // Prefer first bind.
        assert_snapshot!(
            check(
                r#"binds {
                    Mod+P { screenshot; }
                    Print { screenshot; }
                }"#,
                Action::Screenshot(true, None),
            ),
            @" Super + P : Take a screenshot with the screenshot tool set on System"
        );

        // Prefer bind with custom title.
        assert_snapshot!(
            check(
                r#"binds {
                    Mod+P { screenshot; }
                    Print hotkey-overlay-title="My Cool Bind" { screenshot; }
                }"#,
                Action::Screenshot(true, None),
            ),
            @" PrtSc : My Cool Bind"
        );

        // Prefer first bind with custom title.
        assert_snapshot!(
            check(
                r#"binds {
                    Mod+P hotkey-overlay-title="First" { screenshot; }
                    Print hotkey-overlay-title="My Cool Bind" { screenshot; }
                }"#,
                Action::Screenshot(true, None),
            ),
            @" Super + P : First"
        );

        // Any bind with null title hides it.
        assert_snapshot!(
            check(
                r#"binds {
                    Mod+P { screenshot; }
                    Print hotkey-overlay-title=null { screenshot; }
                }"#,
                Action::Screenshot(true, None),
            ),
            @"None"
        );

        // Custom title takes preference over null.
        assert_snapshot!(
            check(
                r#"binds {
                    Mod+P hotkey-overlay-title="Hello" { screenshot; }
                    Print hotkey-overlay-title=null { screenshot; }
                }"#,
                Action::Screenshot(true, None),
            ),
            @" Super + P : Hello"
        );

        // Mod overlapping with trigger.
        assert_snapshot!(
            check(
                r#"binds {
                    Mod+Super_L { screenshot; }
                }"#,
                Action::Screenshot(true, None),
            ),
            @" Super_L : Take a screenshot with the screenshot tool set on System"
        );
        assert_snapshot!(
            check(
                r#"binds {
                    Mod+Super { screenshot; }
                }"#,
                Action::Screenshot(true, None),
            ),
            @" Super : Take a screenshot with the screenshot tool set on System"
        );
        assert_snapshot!(
            check(
                r#"binds {
                    Super+Mod { screenshot; }
                }"#,
                Action::Screenshot(true, None),
            ),
            @" Super : Take a screenshot with the screenshot tool set on System"
        );
    }

    #[test]
    fn the_important_actions_that_are_bound_show_once_by_their_descriptions() {
        let engine = |name: &str, args: Vec<TilingOption>| {
            Action::LayoutAction(String::from(name), args, None)
        };
        let shell = |name: &str| Action::ShellAction(String::from(name), Vec::new());
        let bind = |key: &str, action| default_bind(key.parse().unwrap(), action);
        let mut titled = bind("Mod+S", engine("swap", Vec::new()));
        titled.hotkey_overlay_title = Some(Some(String::from("Swap Two Windows")));
        let binds = [
            bind("Mod+D", shell("toggle-launcher")),
            bind("Mod+N", shell("toggle-notes")),
            bind("Mod+1", engine("focus", vec![TilingOption::Number(1.)])),
            bind("Mod+2", engine("focus", vec![TilingOption::Number(2.)])),
            bind("Mod+G", engine("group", Vec::new())),
            titled,
            bind("Mod+Q", Action::CloseWindow),
            bind("Mod+M", Action::MaximizeWindowToEdges),
        ];
        let mut actions = native();
        actions.extend([
            declared(
                Declarer::Engine,
                "focus",
                Some("Focus a window. The ones off screen come into view."),
                true,
            ),
            declared(Declarer::Engine, "group", Some("Group windows."), false),
            declared(Declarer::Engine, "swap", None, false),
            // Nothing binds it.
            declared(Declarer::Engine, "center", None, true),
            // The engine's, which isn't the shell's of that name.
            declared(Declarer::Engine, "toggle-notes", None, true),
            declared(
                Declarer::Shell,
                "toggle-launcher",
                Some("Show or hide the launcher <here>."),
                true,
            ),
        ]);
        assert_eq!(
            rows(&binds, &actions),
            [
                "Super + Q: Close the focused window",
                "Super + 1: Focus a window",
                "Super + D: Show or hide the launcher &lt;here&gt;",
                "Super + S: Swap Two Windows",
            ]
        );
    }

    #[test]
    fn nothing_important_bound_draws_the_title_alone() {
        assert!(collect_actions(&[], &native()).is_empty());
        let surface = draw(&[], 1.).unwrap();
        assert!(surface.width() > 0 && surface.height() > 0);
    }

    #[test]
    fn test_collect_actions() {
        // Release binds count as bound.
        let config = Config::parse_mem(
            r#"binds {
                Alt {
                    release { toggle-overview; }
                }
                Mod {
                    release { spawn "foot"; }
                }
            }"#,
        )
        .unwrap();

        let actions = collect_actions(&config.binds.0, &native());
        assert_eq!(
            actions,
            [
                &Action::ToggleOverview,
                &Action::Spawn(vec![String::from("foot")]),
            ]
        );

        // A release bind with a custom title adds its action to the list.
        let config = Config::parse_mem(
            r#"binds {
                Mod+Q hotkey-overlay-title="Custom" {
                    release { focus-monitor-left; }
                }
            }"#,
        )
        .unwrap();

        let actions = collect_actions(&config.binds.0, &native());
        assert_eq!(actions, [&Action::FocusMonitorLeft]);

        // Various filtering behavior.
        let config = Config::parse_mem(
            r#"binds {
                XF86AudioMute { spawn "Mute"; }
                Super_L { spawn "Super_L"; }
                Mod { spawn "Mod"; }
                Shift_L { spawn "Shift_L"; }
                Alt { spawn "Alt"; }
                Mod+Shift_L { spawn "Mod+Shift_L"; }
                Super+Ctrl { spawn "Super+Ctrl"; }
                Mod+Alt { spawn "Mod+Alt"; }
            }"#,
        )
        .unwrap();

        let mut snapshot = String::new();
        for action in collect_actions(&config.binds.0, &native()) {
            if let Action::Spawn(args) = action {
                snapshot.push_str(&args[0]);
                snapshot.push('\n');
            }
        }
        assert_snapshot!(snapshot, @"
        Super_L
        Mod
        Mod+Shift_L
        Super+Ctrl
        Mod+Alt
        ");
    }
}
