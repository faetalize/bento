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
mod control_center;
mod declared;
mod displays;
mod engine;
mod environment;
mod input;
mod layout;
mod layouts;
mod location;
mod migrate;
mod multitasking;
mod placements;
mod planned;
mod preview;
mod settings_file;
mod shell;
mod startup;
mod system;
mod theme;
mod title_buttons;
mod wallpaper;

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
                planned::power(),
                input::keyboard(),
                mouse_and_touchpad(),
                planned::tablet(),
            ],
        ),
        Section::new(
            "General",
            vec![
                apps(),
                planned::notifications(),
                location::category(),
                system::category(),
                about::category(),
            ],
        ),
    ]
}

/// What apps get from bento: what starts at login, and whether X11 apps run.
fn apps() -> Category {
    Category::settings("apps", "Apps")
        .icon("ph-squares-four-symbolic")
        .keywords(&["applications", "programs"])
        .group(
            Group::untitled()
                .setting(Setting::page("Startup Apps", "startup"))
                .setting(
                    Setting::planned("X11 Apps", "xwayland-satellite")
                        .keywords(&["xwayland", "x11", "legacy"]),
                ),
        )
        .subpage(startup::category())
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
