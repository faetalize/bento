//! What the app shows: sections of categories in the sidebar, each a page of setting groups.
//!
//! A setting names its place in the config as a dotted path (`layout.focus-ring.width`), reads its
//! current value from the parsed bento config, and knows how to write itself into config.kdl.
//! Adding a setting to a page is one builder chain; see `pages/appearance.rs`.

use niri_config::{Color, Config};

use crate::kdl::{self, Document, Value};

pub type Getter<T> = fn(&Config) -> T;

/// A group of categories in the sidebar, under a title if it has one.
pub struct Section {
    pub title: Option<&'static str>,
    pub categories: Vec<Category>,
}

impl Section {
    pub fn new(title: &'static str, categories: Vec<Category>) -> Self {
        Self {
            title: Some(title),
            categories,
        }
    }

    pub fn untitled(categories: Vec<Category>) -> Self {
        Self {
            title: None,
            categories,
        }
    }
}

/// Where a page is: in the sidebar, or under another page as a subpage or a tab.
#[derive(Clone, Copy)]
pub struct Place<'a> {
    pub category: &'a Category,
    /// The index of the page it's under, in the same list.
    pub parent: Option<usize>,
    /// Whether it's a tab of its parent rather than a subpage.
    pub tab: bool,
}

/// Every page: the sidebar's first, in its order, so a page's index is its sidebar row's, then
/// the pages under them.
pub fn places(sections: &[Section]) -> Vec<Place<'_>> {
    let mut places: Vec<Place> = sections
        .iter()
        .flat_map(|section| &section.categories)
        .map(|category| Place {
            category,
            parent: None,
            tab: false,
        })
        .collect();
    let mut idx = 0;
    while idx < places.len() {
        let category = places[idx].category;
        if let Content::Tabs(tabs) = &category.content {
            places.extend(tabs.iter().map(|category| Place {
                category,
                parent: Some(idx),
                tab: true,
            }));
        }
        places.extend(category.subpages.iter().map(|category| Place {
            category,
            parent: Some(idx),
            tab: false,
        }));
        idx += 1;
    }
    places
}

pub struct Category {
    /// What links, search and settings files name the page by. It stays the same when the page
    /// is renamed or moved, so that what names it keeps working.
    pub id: &'static str,
    pub title: &'static str,
    pub icon: &'static str,
    /// Words search should match besides the title.
    pub keywords: &'static [&'static str],
    /// Builds the category's sidebar row in place of its icon and title.
    pub sidebar_row: Option<fn() -> gtk::Widget>,
    pub content: Content,
    /// Pages this one opens, from rows made with [`Setting::page`], like GNOME's System page
    /// opening About. They aren't in the sidebar.
    pub subpages: Vec<Category>,
    /// Whether it says itself that it isn't all there yet, for what [`is_wip`](Self::is_wip)
    /// can't see, like a page that builds its own rows.
    wip: bool,
    /// Whether search finds it. A page that shows what was picked on another can't be opened on
    /// its own.
    pub listed: bool,
}

pub enum Content {
    /// Groups of settings, built into rows automatically.
    Settings(Vec<Group>),
    /// A page that builds its own widgets, listing what search should find on it.
    Custom {
        build: fn(&crate::page::PageContext) -> gtk::Widget,
        search: Vec<SearchItem>,
    },
    /// Pages shown as tabs of this one, like Mouse and Touchpad.
    Tabs(Vec<Category>),
    /// A page that isn't in the app yet. It's in the sidebar, saying so.
    Planned,
}

/// Something on a custom page that search can jump to.
pub struct SearchItem {
    pub anchor: &'static str,
    pub title: &'static str,
    pub keywords: &'static [&'static str],
}

impl Category {
    fn new(id: &'static str, title: &'static str, content: Content) -> Self {
        Self {
            id,
            title,
            icon: "ph-gear-six-symbolic",
            keywords: &[],
            sidebar_row: None,
            content,
            subpages: Vec::new(),
            wip: false,
            listed: true,
        }
    }

    pub fn settings(id: &'static str, title: &'static str) -> Self {
        Self::new(id, title, Content::Settings(Vec::new()))
    }

    pub fn custom(
        id: &'static str,
        title: &'static str,
        build: fn(&crate::page::PageContext) -> gtk::Widget,
    ) -> Self {
        Self::new(
            id,
            title,
            Content::Custom {
                build,
                search: Vec::new(),
            },
        )
    }

    pub fn planned(id: &'static str, title: &'static str) -> Self {
        Self::new(id, title, Content::Planned)
    }

    pub fn tabs(id: &'static str, title: &'static str, tabs: Vec<Category>) -> Self {
        Self::new(id, title, Content::Tabs(tabs))
    }

    /// Adds a page that a [`Setting::page`] row on this one opens.
    pub fn subpage(mut self, page: Category) -> Self {
        self.subpages.push(page);
        self
    }

    pub fn is_planned(&self) -> bool {
        matches!(self.content, Content::Planned)
    }

    /// Says the page isn't all there yet, though nothing on it is a planned setting.
    pub fn wip(mut self) -> Self {
        self.wip = true;
        self
    }

    /// Keeps it out of search.
    pub fn unlisted(mut self) -> Self {
        self.listed = false;
        self
    }

    /// Whether it's in the app, but not all of it yet: it says so, a setting on it isn't in the
    /// app yet, or a page it opens or one of its tabs isn't all there.
    pub fn is_wip(&self) -> bool {
        let unfinished = |page: &Category| page.is_planned() || page.is_wip();
        match &self.content {
            Content::Planned => false,
            Content::Settings(groups) => {
                self.wip
                    || groups
                        .iter()
                        .flat_map(|group| &group.settings)
                        .any(Setting::is_planned)
                    || self.subpages.iter().any(unfinished)
            }
            Content::Custom { .. } => self.wip || self.subpages.iter().any(unfinished),
            Content::Tabs(tabs) => self.wip || tabs.iter().any(unfinished),
        }
    }

    pub fn icon(mut self, icon: &'static str) -> Self {
        self.icon = icon;
        self
    }

    pub fn keywords(mut self, keywords: &'static [&'static str]) -> Self {
        self.keywords = keywords;
        self
    }

    pub fn sidebar_row(mut self, build: fn() -> gtk::Widget) -> Self {
        self.sidebar_row = Some(build);
        self
    }

    pub fn group(mut self, group: Group) -> Self {
        match &mut self.content {
            Content::Settings(groups) => groups.push(group),
            _ => panic!("only settings pages have groups"),
        }
        self
    }

    pub fn search_item(
        mut self,
        anchor: &'static str,
        title: &'static str,
        keywords: &'static [&'static str],
    ) -> Self {
        match &mut self.content {
            Content::Custom { search, .. } => search.push(SearchItem {
                anchor,
                title,
                keywords,
            }),
            _ => panic!("only custom pages have search items"),
        }
        self
    }
}

pub struct Group {
    pub title: Option<&'static str>,
    pub settings: Vec<Setting>,
    /// Builds the group's widgets itself, for things rows can't show, like a preview.
    pub build: Option<fn(&crate::page::PageContext) -> gtk::Widget>,
    /// What search finds in a group that builds itself.
    pub search: Vec<SearchItem>,
}

impl Group {
    pub fn new(title: &'static str) -> Self {
        Self {
            title: Some(title),
            ..Self::untitled()
        }
    }

    pub fn untitled() -> Self {
        Self {
            title: None,
            settings: Vec::new(),
            build: None,
            search: Vec::new(),
        }
    }

    pub fn custom(build: fn(&crate::page::PageContext) -> gtk::Widget) -> Self {
        Self {
            build: Some(build),
            ..Self::untitled()
        }
    }

    pub fn search_item(
        mut self,
        anchor: &'static str,
        title: &'static str,
        keywords: &'static [&'static str],
    ) -> Self {
        self.search.push(SearchItem {
            anchor,
            title,
            keywords,
        });
        self
    }

    pub fn setting(mut self, setting: Setting) -> Self {
        self.settings.push(setting);
        self
    }
}

/// How a switch is spelled in the config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoolStyle {
    /// `numlock` for true, `numlock false` for false.
    Flag,
    /// `draw-behind-window true` or `draw-behind-window false`.
    Arg,
    /// `tap` for true, nothing for false.
    Presence,
    /// The path is a section, which gets an `on` or `off` child.
    OnOff,
}

pub enum Control {
    Switch {
        get: Getter<bool>,
        style: BoolStyle,
        /// The switch shows the opposite of what the config says, like "Middle-click paste" for
        /// `disable-primary`.
        inverted: bool,
    },
    Number {
        get: Getter<f64>,
        min: f64,
        max: f64,
        step: f64,
        digits: u32,
        /// Shown as a slider, for values where the feel matters more than the exact number.
        slider: bool,
        /// How a slider spells its value, like "600 ms".
        format: Option<fn(f64) -> String>,
    },
    /// One of a fixed set of words. `None` is "leave it unset".
    Choice {
        get: Getter<Option<&'static str>>,
        choices: Vec<(Option<&'static str>, &'static str)>,
    },
    Text {
        get: Getter<String>,
    },
    Color {
        get: Getter<Color>,
    },
    /// A row that opens the page with this id.
    Page {
        id: &'static str,
    },
    /// A setting that isn't in the app yet: a row that says so, and does nothing.
    Planned,
}

/// The value a row hands back to its setting.
#[derive(Debug, Clone)]
pub enum Input {
    Bool(bool),
    Number(f64),
    Choice(Option<&'static str>),
    Text(String),
    Color(Color),
}

pub struct Setting {
    pub path: &'static str,
    pub title: &'static str,
    /// A line under the title that says what it's for.
    pub subtitle: Option<&'static str>,
    pub keywords: &'static [&'static str],
    pub control: Control,
    /// Settings that only matter while this switch is on. The switch becomes an expander row
    /// holding them.
    pub children: Vec<Setting>,
    /// What this switch writes along with its own path: each path is removed when it's switched
    /// off, and given its value when it's switched on and has none.
    pub along: Vec<(&'static str, Value)>,
    /// Paths a change to this setting makes wrong, removed whenever it's written, like a place's
    /// name when its coordinates are typed in.
    pub clears: Vec<&'static str>,
    /// How it's written, for a setting the config doesn't spell as its control would, like a hot
    /// corner, where naming none means the top-left one.
    pub writer: Option<Writer>,
}

/// Writes a setting's value at its path.
pub type Writer = fn(&mut Document, &[&'static str], Input);

impl Setting {
    /// Whether it, or one of the settings it holds, isn't in the app yet.
    pub fn is_planned(&self) -> bool {
        matches!(self.control, Control::Planned) || self.children.iter().any(Setting::is_planned)
    }

    fn new(title: &'static str, path: &'static str, control: Control) -> Self {
        Self {
            path,
            title,
            subtitle: None,
            keywords: &[],
            control,
            children: Vec::new(),
            along: Vec::new(),
            clears: Vec::new(),
            writer: None,
        }
    }

    pub fn switch(title: &'static str, path: &'static str, get: Getter<bool>) -> Self {
        Self::new(
            title,
            path,
            Control::Switch {
                get,
                style: BoolStyle::Flag,
                inverted: false,
            },
        )
    }

    pub fn number(title: &'static str, path: &'static str, get: Getter<f64>) -> Self {
        Self::new(
            title,
            path,
            Control::Number {
                get,
                min: 0.,
                max: 100.,
                step: 1.,
                digits: 0,
                slider: false,
                format: None,
            },
        )
    }

    pub fn choice(
        title: &'static str,
        path: &'static str,
        get: Getter<Option<&'static str>>,
    ) -> Self {
        Self::new(
            title,
            path,
            Control::Choice {
                get,
                choices: Vec::new(),
            },
        )
    }

    pub fn text(title: &'static str, path: &'static str, get: Getter<String>) -> Self {
        Self::new(title, path, Control::Text { get })
    }

    pub fn color(title: &'static str, path: &'static str, get: Getter<Color>) -> Self {
        Self::new(title, path, Control::Color { get })
    }

    /// A row that opens the page `id`, a subpage of the page it's on.
    pub fn page(title: &'static str, id: &'static str) -> Self {
        Self::new(title, id, Control::Page { id })
    }

    /// A setting that isn't in the app yet, at the config path it'll write.
    pub fn planned(title: &'static str, path: &'static str) -> Self {
        Self::new(title, path, Control::Planned)
    }

    pub fn keywords(mut self, keywords: &'static [&'static str]) -> Self {
        self.keywords = keywords;
        self
    }

    /// A line under its title that says what it's for. A text setting's row can't show one: it's
    /// an entry, whose title is its placeholder.
    pub fn subtitle(mut self, subtitle: &'static str) -> Self {
        assert!(
            !matches!(self.control, Control::Text { .. }),
            "a text setting's row can't show a subtitle"
        );
        self.subtitle = Some(subtitle);
        self
    }

    /// Puts settings under this switch, shown when it's on.
    pub fn expands(mut self, children: Vec<Setting>) -> Self {
        assert!(
            matches!(self.control, Control::Switch { .. }),
            "only switches expand"
        );
        self.children = children;
        self
    }

    /// Writes `path` along with this switch: removed when it's off, and `value` when it's on
    /// without one.
    pub fn along(mut self, path: &'static str, value: Value) -> Self {
        self.along.push((path, value));
        self
    }

    /// Writes it with `writer` instead of as its control would.
    pub fn writes_with(mut self, writer: Writer) -> Self {
        self.writer = Some(writer);
        self
    }

    /// Removes `path` whenever this setting is written.
    pub fn clears(mut self, path: &'static str) -> Self {
        self.clears.push(path);
        self
    }

    pub fn style(mut self, new_style: BoolStyle) -> Self {
        match &mut self.control {
            Control::Switch { style, .. } => *style = new_style,
            _ => panic!("only switches have a style"),
        }
        self
    }

    pub fn inverted(mut self) -> Self {
        match &mut self.control {
            Control::Switch { inverted, .. } => *inverted = true,
            _ => panic!("only switches can be inverted"),
        }
        self
    }

    pub fn range(mut self, new_min: f64, new_max: f64, new_step: f64) -> Self {
        match &mut self.control {
            Control::Number { min, max, step, .. } => {
                *min = new_min;
                *max = new_max;
                *step = new_step;
            }
            _ => panic!("only numbers have a range"),
        }
        self
    }

    /// Decimal places. Settings with none are written as integers, which some of bento's
    /// settings require.
    pub fn digits(mut self, new_digits: u32) -> Self {
        match &mut self.control {
            Control::Number { digits, .. } => *digits = new_digits,
            _ => panic!("only numbers have digits"),
        }
        self
    }

    pub fn slider(mut self) -> Self {
        match &mut self.control {
            Control::Number { slider, .. } => *slider = true,
            _ => panic!("only numbers can be sliders"),
        }
        self
    }

    pub fn format(mut self, new_format: fn(f64) -> String) -> Self {
        match &mut self.control {
            Control::Number { format, .. } => *format = Some(new_format),
            _ => panic!("only numbers have a format"),
        }
        self
    }

    pub fn option(mut self, value: Option<&'static str>, label: &'static str) -> Self {
        match &mut self.control {
            Control::Choice { choices, .. } => choices.push((value, label)),
            _ => panic!("only choices have options"),
        }
        self
    }

    /// Where search jumps to for it: its row's name among every page's.
    pub fn anchor(&self) -> String {
        match self.control {
            // A page's id can be a setting's path too, like `blur`, the Blur & Glass page and the
            // switch on it.
            Control::Page { id } => format!("page:{id}"),
            _ => self.path.to_owned(),
        }
    }

    pub fn path_parts(&self) -> Vec<&'static str> {
        kdl::split(self.path)
    }

    /// Writes a value into the config.
    pub fn write(&self, doc: &mut Document, input: Input) {
        for cleared in &self.clears {
            doc.remove(&kdl::split(cleared));
        }
        let path = self.path_parts();
        if let Some(writer) = self.writer {
            writer(doc, &path, input);
            return;
        }
        match (&self.control, input) {
            (
                Control::Switch {
                    style, inverted, ..
                },
                Input::Bool(on),
            ) => {
                let value = on != *inverted;
                for (other, given) in &self.along {
                    let other = kdl::split(other);
                    if !value {
                        doc.remove(&other);
                    } else if doc.get(&other).is_none() {
                        doc.set(&other, vec![given.clone()]);
                    }
                }
                match style {
                    BoolStyle::Flag if value => doc.set(&path, Vec::new()),
                    BoolStyle::Flag | BoolStyle::Arg => doc.set(&path, vec![Value::Bool(value)]),
                    BoolStyle::Presence if value => {
                        if doc.get(&path).is_none() {
                            doc.set(&path, Vec::new());
                        }
                    }
                    BoolStyle::Presence => {
                        doc.remove(&path);
                    }
                    BoolStyle::OnOff => {
                        let [mut on, mut off] = [path.clone(), path];
                        on.push("on");
                        off.push("off");
                        doc.remove(&on);
                        doc.remove(&off);
                        doc.set(if value { &on } else { &off }, Vec::new());
                    }
                }
            }
            (Control::Number { digits, .. }, Input::Number(x)) => {
                let value = if *digits == 0 {
                    Value::Int(x.round() as i64)
                } else {
                    Value::Float(round_to(x, *digits))
                };
                doc.set(&path, vec![value]);
            }
            (Control::Choice { .. }, Input::Choice(Some(word))) => {
                doc.set(&path, vec![Value::Str(word.to_owned())]);
            }
            // Leaving a choice or text unset gives the default.
            (Control::Choice { .. }, Input::Choice(None)) => {
                doc.remove(&path);
            }
            (Control::Text { .. }, Input::Text(text)) if text.is_empty() => {
                doc.remove(&path);
            }
            (Control::Text { .. }, Input::Text(text)) => {
                doc.set(&path, vec![Value::Str(text)]);
            }
            (Control::Color { .. }, Input::Color(color)) => {
                doc.set(&path, vec![Value::Str(color_to_hex(color))]);
            }
            (_, input) => panic!("{input:?} doesn't fit the setting at {}", self.path),
        }
    }
}

fn round_to(x: f64, digits: u32) -> f64 {
    let factor = 10f64.powi(digits as i32);
    (x * factor).round() / factor
}

pub fn color_to_hex(color: Color) -> String {
    let [r, g, b, a] = color.to_array_unpremul().map(|x| (x * 255.).round() as u8);
    if a == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_to_a_page_doesnt_share_its_anchor_with_a_setting_of_the_same_name() {
        // Blur & Glass is the page `blur`, and blur's switch on it is the setting `blur`: search
        // going to one mustn't land on the other.
        let link = Setting::page("Blur & Glass", "blur");
        let switch = Setting::switch("Blur", "blur", |_| false);
        assert_ne!(link.anchor(), switch.anchor());
    }
}
