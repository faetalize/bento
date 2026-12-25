//! A dialog that lists things to pick one of, filtered as you type.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

/// How many rows are made at a time: more than the dialog has room for.
const SHOWN: usize = 20;

/// A row of the list.
#[derive(Debug, Clone, Default)]
pub struct Item {
    pub title: String,
    pub subtitle: String,
    /// What's at its end, dimmed.
    pub end: String,
    /// Whether it's the one picked now.
    pub current: bool,
    /// More words that find it, whole, like a layout's code.
    pub codes: Vec<String>,
}

impl Item {
    /// Whether each word of `query`, in lowercase, is somewhere in it.
    fn matches(&self, query: &str) -> bool {
        let text = format!("{} {}", self.title, self.subtitle).to_lowercase();
        query
            .split_whitespace()
            .all(|word| text.contains(word) || self.codes.iter().any(|code| code == word))
    }
}

fn row(item: &Item) -> adw::ActionRow {
    let row = adw::ActionRow::new();
    // Before the texts: names have an `&` in them, which would break as markup.
    row.set_use_markup(false);
    row.set_title(&item.title);
    row.set_subtitle(&item.subtitle);
    if !item.end.is_empty() {
        let end = gtk::Label::builder()
            .label(&item.end)
            .css_classes(["dim-label", "numeric"])
            .build();
        row.add_suffix(&end);
    }
    if item.current {
        row.add_suffix(&gtk::Image::from_icon_name("object-select-symbolic"));
    }
    row
}

/// Opens the dialog over `parent`, and calls `pick` with the index of the item picked.
pub fn open(
    parent: &impl IsA<gtk::Widget>,
    title: &str,
    placeholder: &str,
    items: Vec<Item>,
    pick: impl Fn(usize) + 'static,
) {
    let search = gtk::SearchEntry::builder()
        .placeholder_text(placeholder)
        .margin_start(12)
        .margin_end(12)
        .margin_bottom(6)
        .build();
    let list = gtk::ListBox::builder()
        .css_classes(["navigation-sidebar"])
        .activate_on_single_click(true)
        .build();
    let items = Rc::new(items);
    // Hundreds of rows take a moment to make, so those that don't show yet come after the dialog.
    for item in items.iter().take(SHOWN) {
        list.append(&row(item));
    }
    {
        let (items, list, mut next) = (items.clone(), list.downgrade(), SHOWN);
        glib::idle_add_local(move || {
            let (Some(list), Some(rest)) = (list.upgrade(), items.get(next..)) else {
                return glib::ControlFlow::Break;
            };
            for item in rest.iter().take(SHOWN) {
                list.append(&row(item));
            }
            next += SHOWN;
            glib::ControlFlow::Continue
        });
    }

    let query = Rc::new(RefCell::new(String::new()));
    {
        let query = query.clone();
        list.set_filter_func(move |row| items[row.index() as usize].matches(&query.borrow()));
    }
    {
        let list = list.clone();
        search.connect_search_changed(move |entry| {
            *query.borrow_mut() = entry.text().to_lowercase();
            list.invalidate_filter();
        });
    }

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.add_top_bar(&search);
    toolbar.set_content(Some(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&list)
            .build(),
    ));
    let dialog = adw::Dialog::builder()
        .title(title)
        .content_width(420)
        .content_height(560)
        .child(&toolbar)
        .focus_widget(&search)
        .build();
    {
        let dialog = dialog.clone();
        list.connect_row_activated(move |_, row| {
            pick(row.index() as usize);
            dialog.close();
        });
    }
    dialog.present(Some(parent));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_finds_by_the_title_the_subtitle_and_whole_codes() {
        let item = Item {
            title: String::from("Lisbon"),
            subtitle: String::from("Portugal  ·  UTC+1"),
            codes: vec![String::from("pt")],
            ..Default::default()
        };
        assert!(item.matches(""));
        assert!(item.matches("lisb"));
        assert!(item.matches("portugal lis"));
        assert!(item.matches("pt"));
        assert!(!item.matches("p t x"));
        assert!(!item.matches("madrid"));
    }
}
