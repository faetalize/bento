//! Notifications. bento's shell shows them, so what the page sets is what the running shell
//! declares for it, and the page says so when the shell declares nothing.

use std::time::Duration;

use adw::prelude::*;
use gtk::glib;

use crate::model::Category;
use crate::page::PageContext;

pub fn category() -> Category {
    Category::custom("notifications", "Notifications", build)
        .icon("ph-bell-symbolic")
        .keywords(&["do not disturb", "banners", "alerts", "sounds", "chime"])
}

/// What stands in for the settings when there are none. Those the shell declares go after it.
fn build(ctx: &PageContext) -> gtk::Widget {
    let none = adw::StatusPage::builder()
        .icon_name("ph-bell-symbolic")
        .title("No Notification Settings")
        .description("They come from bento's shell, which isn't showing notifications now.")
        .vexpand(true)
        .build();
    none.set_visible(!super::declared::any_on("notifications"));

    // bento reads the files a moment after a write, so ask again a few times.
    let weak = none.downgrade();
    ctx.store.subscribe(move || {
        for delay in [200, 700, 2000] {
            let weak = weak.clone();
            glib::timeout_add_local_once(Duration::from_millis(delay), move || {
                if let Some(none) = weak.upgrade() {
                    none.set_visible(!super::declared::any_on("notifications"));
                }
            });
        }
    });
    none.upcast()
}
