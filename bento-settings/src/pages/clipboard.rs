//! Clipboard Access: the Flatpak apps that get the data-control clipboard protocols, as the
//! config's `clipboard { allow-control "app.id" }` lists them.
//!
//! Sandboxed apps only reach the clipboard through their focused window. Password managers copy
//! from a helper that has no window, so they need this to copy at all.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;

use super::installed_apps::{installed_apps, App};
use crate::kdl::{Document, Value};
use crate::model::Category;
use crate::page::{self, PageContext};
use crate::store::File;

const NODE: &str = "allow-control";

pub fn category() -> Category {
    Category::custom("clipboard-access", "Clipboard Access", build)
        .icon("ph-clipboard-text-symbolic")
        .keywords(&[
            "clipboard",
            "copy",
            "paste",
            "flatpak",
            "sandbox",
            "password manager",
            "data control",
        ])
        .search_item(
            "clipboard-access.apps",
            "Clipboard Access",
            &["clipboard", "copy", "paste", "flatpak", "password manager"],
        )
}

/// The app ids the config at `main` and the files it includes allow, each with its file, in the
/// order bento reads them.
fn allowed(main: &Path) -> Vec<(String, PathBuf)> {
    let mut files: Vec<PathBuf> = Vec::new();
    crate::includes::walk(main, &mut |file, name, _| {
        if name == "clipboard" && !files.iter().any(|f| f == file) {
            files.push(file.to_owned());
        }
        false
    });
    let mut allowed = Vec::new();
    for file in files {
        let Some(doc) = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| Document::parse(text).ok())
        else {
            continue;
        };
        for (id, _) in allowed_in(&doc) {
            allowed.push((id, file.clone()));
        }
    }
    allowed
}

/// The app ids a file's `clipboard {}` allows, each with its line's arguments as written.
fn allowed_in(doc: &Document) -> Vec<(String, Vec<Value>)> {
    doc.blocks("clipboard")
        .iter()
        .flat_map(|block| block.top_level())
        .filter(|(name, _)| name == NODE)
        .filter_map(|(_, args)| match args.first() {
            Some(Value::Str(id)) => Some((id.clone(), args)),
            _ => None,
        })
        .collect()
}

fn allow(doc: &mut Document, id: String) {
    doc.edit_block("clipboard", |block| {
        block.add_top_level(NODE, vec![Value::Str(id)]);
    });
}

fn disallow(doc: &mut Document, id: &str) {
    let lines: Vec<Vec<Value>> = allowed_in(doc)
        .into_iter()
        .filter(|(allowed, _)| allowed == id)
        .map(|(_, args)| args)
        .collect();
    doc.edit_block("clipboard", |block| {
        for args in &lines {
            while block.remove_top_level(NODE, args) {}
        }
    });
}

struct View {
    ctx: PageContext,
    column: gtk::Box,
    apps: RefCell<Option<Rc<Vec<App>>>>,
    /// Makes each queued change its own, so a second one doesn't replace the first.
    changes: Cell<u32>,
}

impl View {
    fn apps(&self) -> Rc<Vec<App>> {
        self.apps
            .borrow_mut()
            .get_or_insert_with(|| Rc::new(installed_apps()))
            .clone()
    }

    /// Changes the config file `file`, the config itself or a file it includes.
    fn edit(&self, file: &Path, what: &str, f: impl FnOnce(&mut Document) + Send + 'static) {
        self.changes.set(self.changes.get() + 1);
        let key = format!("clipboard-access.{what}.{}", self.changes.get());
        if file == self.ctx.store.config_path() {
            self.ctx.store.edit(&key, f);
        } else {
            self.ctx
                .store
                .edit_in(File::Included(file.to_owned()), &key, f);
        }
    }
}

fn build(ctx: &PageContext) -> gtk::Widget {
    let view = Rc::new(View {
        ctx: ctx.clone(),
        column: gtk::Box::new(gtk::Orientation::Vertical, 24),
        apps: RefCell::new(None),
        changes: Cell::new(0),
    });
    refresh(&view);
    {
        let weak = Rc::downgrade(&view);
        ctx.store.subscribe(move || {
            if let Some(view) = weak.upgrade().filter(|view| view.column.is_mapped()) {
                refresh(&view);
            }
        });
    }
    {
        let weak = Rc::downgrade(&view);
        view.column.connect_map(move |_| {
            if let Some(view) = weak.upgrade() {
                refresh(&view);
            }
        });
    }
    let column = view.column.clone();
    page::keep_alive(&column, view);
    column.upcast()
}

fn refresh(view: &Rc<View>) {
    while let Some(child) = view.column.first_child() {
        view.column.remove(&child);
    }
    view.column.append(&apps_group(view));
}

fn app_icon(app: Option<&App>) -> gtk::Image {
    let image = match app.and_then(|app| app.icon.as_ref()) {
        Some(icon) => gtk::Image::from_gicon(icon),
        None => gtk::Image::from_icon_name("application-x-executable-symbolic"),
    };
    image.set_pixel_size(32);
    image
}

fn apps_group(view: &Rc<View>) -> gtk::Widget {
    // Untitled: the header bar already says "Clipboard Access".
    let group = adw::PreferencesGroup::builder()
        .description(
            "Sandboxed apps can't read or set the clipboard unless they're focused. Apps here \
             can, like apps installed outside Flatpak. An app gets it the next time it opens.",
        )
        .build();
    view.ctx.anchor("clipboard-access.apps", &group);

    let apps = view.apps();
    let mut shown: Vec<String> = Vec::new();
    for (id, _) in allowed(view.ctx.store.config_path()) {
        // Listed twice, once is enough to show: removing it takes out every line.
        if shown.contains(&id) {
            continue;
        }
        shown.push(id.clone());
        let app = apps.iter().find(|app| app.flatpak_id() == Some(&id));
        // Names and ids are plain text, not markup.
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title(app.map_or(id.as_str(), |app| app.name.as_str()))
            .subtitle(&id)
            .subtitle_lines(1)
            .build();
        row.add_prefix(&app_icon(app));

        let remove = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text("Remove")
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let weak = Rc::downgrade(view);
        remove.connect_clicked(move |_| {
            let Some(view) = weak.upgrade() else { return };
            let main = view.ctx.store.config_path().to_owned();
            // Every file that lists it, so it's gone and not still allowed from an include.
            let mut files: Vec<PathBuf> = allowed(&main)
                .into_iter()
                .filter(|(allowed, _)| *allowed == id)
                .map(|(_, file)| file)
                .collect();
            files.dedup();
            for file in files {
                let id = id.clone();
                view.edit(&file, "remove", move |doc| disallow(doc, &id));
            }
        });
        row.add_suffix(&remove);
        group.add(&row);
    }

    let add = adw::ButtonRow::builder()
        .title("Add App…")
        .start_icon_name("list-add-symbolic")
        .build();
    let weak = Rc::downgrade(view);
    add.connect_activated(move |row| {
        if let Some(view) = weak.upgrade() {
            add_dialog(&view, row);
        }
    });
    group.add(&add);
    group.upcast()
}

/// Picks a Flatpak app that isn't allowed yet and allows it.
fn add_dialog(view: &Rc<View>, parent: &impl IsA<gtk::Widget>) {
    let search = adw::EntryRow::builder().title("Search Apps").build();
    search.add_prefix(&gtk::Image::from_icon_name("system-search-symbolic"));
    let list = adw::PreferencesGroup::builder()
        .title("Flatpak Apps")
        .build();
    list.add(&search);

    let page = adw::PreferencesPage::new();
    page.add(&list);

    let cancel = gtk::Button::builder().label("Cancel").build();
    let header = adw::HeaderBar::builder()
        .show_start_title_buttons(false)
        .show_end_title_buttons(false)
        .build();
    header.pack_start(&cancel);
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&page));

    let dialog = adw::Dialog::builder()
        .title("Add App")
        .content_width(480)
        .content_height(640)
        .child(&toolbar)
        .build();

    let main = view.ctx.store.config_path().to_owned();
    let taken: Vec<String> = allowed(&main).into_iter().map(|(id, _)| id).collect();
    let rows: Rc<RefCell<Vec<(adw::ActionRow, String)>>> = Rc::default();
    for app in view.apps().iter() {
        let Some(id) = app.flatpak_id() else { continue };
        if taken.iter().any(|taken| taken == id) {
            continue;
        }
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title(&app.name)
            .subtitle(id)
            .activatable(true)
            .build();
        row.add_prefix(&app_icon(Some(app)));
        let (weak, dialog_weak, main, id) = (
            Rc::downgrade(view),
            dialog.downgrade(),
            main.clone(),
            id.to_owned(),
        );
        row.connect_activated(move |_| {
            if let Some(view) = weak.upgrade() {
                let id = id.clone();
                view.edit(&main, "add", move |doc| allow(doc, id));
            }
            if let Some(dialog) = dialog_weak.upgrade() {
                dialog.close();
            }
        });
        list.add(&row);
        rows.borrow_mut().push((row, app.name.to_lowercase()));
    }
    if rows.borrow().is_empty() {
        let none = adw::ActionRow::builder()
            .title("No Flatpak apps to add")
            .css_classes(["dim-label"])
            .build();
        list.add(&none);
    }
    {
        let rows = rows.clone();
        search.connect_changed(move |search| {
            let query = search.text().to_lowercase();
            for (row, name) in rows.borrow().iter() {
                row.set_visible(name.contains(query.trim()));
            }
        });
    }
    {
        let dialog = dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
        });
    }
    dialog.present(Some(parent));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(text: &str) -> Document {
        Document::parse(text.to_owned()).unwrap()
    }

    fn ids(doc: &Document) -> Vec<String> {
        allowed_in(doc).into_iter().map(|(id, _)| id).collect()
    }

    #[test]
    fn allowing_an_app_adds_a_line_to_the_clipboard_section() {
        let mut config = doc("input {\n}\n");
        allow(&mut config, String::from("me.proton.Pass"));
        allow(&mut config, String::from("com.bitwarden.desktop"));
        assert_eq!(ids(&config), ["me.proton.Pass", "com.bitwarden.desktop"]);
        // It reads back as the compositor reads it.
        let parsed = niri_config::Config::parse_mem(config.text()).unwrap();
        assert_eq!(
            parsed.clipboard.allow_control,
            ["me.proton.Pass", "com.bitwarden.desktop"]
        );
    }

    #[test]
    fn removing_an_app_leaves_the_rest_of_the_section() {
        let mut config = doc(
            "clipboard {\n    disable-primary\n    allow-control \"me.proton.Pass\"\n    \
             allow-control \"com.bitwarden.desktop\"\n}\n",
        );
        disallow(&mut config, "me.proton.Pass");
        assert_eq!(ids(&config), ["com.bitwarden.desktop"]);
        assert!(
            config.text().contains("disable-primary"),
            "{}",
            config.text()
        );

        disallow(&mut config, "com.bitwarden.desktop");
        assert!(ids(&config).is_empty());
        assert!(
            config.text().contains("disable-primary"),
            "{}",
            config.text()
        );
    }
}
