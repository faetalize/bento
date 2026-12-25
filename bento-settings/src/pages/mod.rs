//! Every page, in sidebar order. Add a page by writing a function that returns a `Category` and
//! listing it in a section here.

mod about;
mod account;
mod appearance;
mod bind_list;
pub mod binds;
mod blur;
mod blur_live;
mod blur_preview;
mod chord_line;
mod clipboard;
mod clock;
mod control_center;
mod declared;
mod displays;
mod engine;
mod environment;
mod input;
mod installed_apps;
mod layout;
mod layouts;
mod location;
mod migrate;
mod multitasking;
mod notifications;
mod picker;
mod placements;
mod planned;
mod power;
mod preview;
mod region;
mod settings_file;
mod shell;
mod startup;
mod system;
mod theme;
mod title_buttons;
mod usage;
mod wallpaper;
mod workspaces;

pub use declared::{placed, search_index};

use crate::model::{Category, Group, Section, Setting};

pub fn sections() -> Vec<Section> {
    vec![
        Section::untitled(vec![account::category()]),
        Section::new(
            "Desktop",
            vec![
                engine::category(),
                multitasking::category(),
                control_center::category(),
                binds::category(),
            ],
        ),
        Section::new(
            "Personalization",
            vec![appearance::category(), layout::category()],
        ),
        Section::new(
            "Devices",
            vec![
                displays::category(),
                planned::audio(),
                power::category(),
                input::keyboard(),
                mouse_and_touchpad(),
                planned::tablet(),
            ],
        ),
        Section::new(
            "General",
            vec![
                apps(),
                notifications::category(),
                usage::privacy(),
                location::category(),
                system::category(),
                about::category(),
            ],
        ),
    ]
}

/// What apps get from bento: what starts at login, what reaches the clipboard, and whether X11
/// apps run; and each app's own page.
fn apps() -> Category {
    Category::settings("apps", "Apps")
        .icon("ph-squares-four-symbolic")
        .keywords(&["applications", "programs"])
        .group(
            Group::untitled()
                .setting(Setting::page("Startup Apps", "startup"))
                .setting(
                    Setting::page("Clipboard Access", "clipboard-access").keywords(&[
                        "clipboard",
                        "copy",
                        "paste",
                        "flatpak",
                        "sandbox",
                        "password manager",
                    ]),
                )
                .setting(
                    Setting::planned("X11 Apps", "xwayland-satellite")
                        .keywords(&["xwayland", "x11", "legacy"]),
                ),
        )
        .group(Group::custom(usage::installed))
        .subpage(startup::category())
        .subpage(clipboard::category())
        .subpage(usage::app())
}

/// One page with a tab for each, like GNOME's. Each tab keeps its own id, which settings name.
fn mouse_and_touchpad() -> Category {
    Category::tabs(
        "mouse-and-touchpad",
        "Mouse & Touchpad",
        vec![input::mouse(), input::touchpad()],
    )
    .icon("ph-mouse-simple-symbolic")
    .keywords(&["pointer", "trackpad", "cursor"])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_that_arent_all_there_say_so() {
        let sections = sections();
        let wip: Vec<&str> = sections
            .iter()
            .flat_map(|section| &section.categories)
            .filter(|category| category.is_wip())
            .map(|category| category.id)
            .collect();
        // A planned setting on it, a planned page it opens, an unfinished tab, or its own say.
        for id in [
            "binds",
            "layout",
            "displays",
            "power",
            "mouse-and-touchpad",
            "apps",
        ] {
            assert!(wip.contains(&id), "{id} isn't WIP: {wip:?}");
        }
        // A page that isn't in the app at all is Planned, not WIP.
        assert!(!wip.contains(&"audio"), "{wip:?}");
        // All of it is there.
        assert!(!wip.contains(&"location"), "{wip:?}");
    }

    #[test]
    fn every_page_a_setting_can_name_is_a_page_of_the_app() {
        let sections = sections();
        let ids: Vec<&str> = crate::model::places(&sections)
            .iter()
            .map(|place| place.category.id)
            .collect();
        for page in niri_config::SETTINGS_PAGES {
            assert!(ids.contains(page), "the app has no page {page:?}");
        }
    }
}
