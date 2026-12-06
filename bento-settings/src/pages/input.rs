use niri_config::input::{AccelProfile, ClickMethod, ScrollMethod, TrackLayout};

use crate::model::{BoolStyle, Category, Group, Setting};

/// Pointer speed relative to the default, which is 0.
fn speed(x: f64) -> String {
    if x.abs() < 0.005 {
        String::from("Default")
    } else {
        format!("{:+.0}%", x * 100.).replace('-', "−")
    }
}

fn accel_profile(profile: Option<AccelProfile>) -> Option<&'static str> {
    profile.map(|profile| match profile {
        AccelProfile::Adaptive => "adaptive",
        AccelProfile::Flat => "flat",
    })
}

pub fn keyboard() -> Category {
    Category::settings("keyboard", "Keyboard")
        .icon("ph-keyboard-symbolic")
        .keywords(&["xkb", "typing", "language"])
        .group(Group::custom(super::layouts::build).search_item(
            "keyboard.layouts",
            "Layouts",
            &[
                "language", "xkb", "us", "qwerty", "azerty", "dvorak", "colemak",
            ],
        ))
        .group(
            Group::untitled()
                .setting(
                    Setting::choice("Switch Layouts", "input.keyboard.track-layout", |c| {
                        Some(match c.input.keyboard.track_layout {
                            TrackLayout::Global => "global",
                            TrackLayout::Window => "window",
                        })
                    })
                    .option(Some("global"), "Everywhere")
                    .option(Some("window"), "Per Window")
                    .keywords(&["track layout"]),
                )
                .setting(
                    Setting::text("Options", "input.keyboard.xkb.options", |c| {
                        c.input.keyboard.xkb.options.clone().unwrap_or_default()
                    })
                    .keywords(&["compose", "caps lock", "xkb options"]),
                ),
        )
        .group(
            Group::new("Typing")
                .setting(
                    Setting::number("Repeat Delay", "input.keyboard.repeat-delay", |c| {
                        c.input.keyboard.repeat_delay.into()
                    })
                    .range(150., 1000., 10.)
                    .slider()
                    .format(|x| format!("{x:.0} ms"))
                    .keywords(&["key repeat", "hold"]),
                )
                .setting(
                    Setting::number("Repeat Rate", "input.keyboard.repeat-rate", |c| {
                        c.input.keyboard.repeat_rate.into()
                    })
                    .range(5., 80., 1.)
                    .slider()
                    .format(|x| format!("{x:.0}/s"))
                    .keywords(&["key repeat", "speed"]),
                )
                .setting(
                    Setting::switch("Num Lock", "input.keyboard.numlock", |c| {
                        c.input.keyboard.numlock
                    })
                    .keywords(&["numpad", "number"]),
                ),
        )
}

// Mouse and Touchpad are tabs of one page, so the same settings are in the same places on both:
// Pointer, Clicking and Scrolling, with speed, acceleration and handedness first.

pub fn mouse() -> Category {
    Category::settings("mouse", "Mouse")
        .icon("ph-mouse-simple-symbolic")
        .keywords(&["pointer", "cursor"])
        .group(
            Group::new("Pointer")
                .setting(
                    Setting::number("Speed", "input.mouse.accel-speed", |c| {
                        c.input.mouse.accel_speed.0
                    })
                    .range(-1., 1., 0.05)
                    .digits(2)
                    .slider()
                    .format(speed)
                    .keywords(&["sensitivity", "dpi"]),
                )
                .setting(
                    Setting::choice("Acceleration", "input.mouse.accel-profile", |c| {
                        accel_profile(c.input.mouse.accel_profile)
                    })
                    .option(None, "Default")
                    .option(Some("adaptive"), "Adaptive")
                    .option(Some("flat"), "Flat")
                    .keywords(&["profile", "raw input"]),
                )
                .setting(
                    Setting::switch("Left-Handed", "input.mouse.left-handed", |c| {
                        c.input.mouse.left_handed
                    })
                    .style(BoolStyle::Presence)
                    .keywords(&["swap buttons"]),
                )
                .setting(Setting::switch(
                    "Hide While Typing",
                    "cursor.hide-when-typing",
                    |c| c.cursor.hide_when_typing,
                ))
                .setting(
                    Setting::planned("Hide After Inactivity", "cursor.hide-after-inactive-ms")
                        .keywords(&["idle", "cursor"]),
                ),
        )
        .group(
            Group::new("Clicking")
                .setting(
                    Setting::switch(
                        "Middle-Click Emulation",
                        "input.mouse.middle-emulation",
                        |c| c.input.mouse.middle_emulation,
                    )
                    .style(BoolStyle::Presence)
                    .keywords(&["middle button"]),
                )
                .setting(
                    Setting::switch("Middle-Click Paste", "clipboard.disable-primary", |c| {
                        c.clipboard.disable_primary
                    })
                    .inverted()
                    .keywords(&["primary selection", "clipboard"]),
                ),
        )
        .group(
            Group::new("Scrolling")
                .setting(
                    Setting::switch("Natural Scrolling", "input.mouse.natural-scroll", |c| {
                        c.input.mouse.natural_scroll
                    })
                    .style(BoolStyle::Presence)
                    .keywords(&["reverse", "invert"]),
                )
                .setting(
                    Setting::planned("Scroll Speed", "input.mouse.scroll-factor")
                        .keywords(&["scroll factor", "wheel"]),
                ),
        )
}

pub fn touchpad() -> Category {
    Category::settings("touchpad", "Touchpad")
        .icon("ph-hand-tap-symbolic")
        .keywords(&["trackpad", "laptop"])
        .group(
            Group::new("Pointer")
                .setting(
                    Setting::number("Speed", "input.touchpad.accel-speed", |c| {
                        c.input.touchpad.accel_speed.0
                    })
                    .range(-1., 1., 0.05)
                    .digits(2)
                    .slider()
                    .format(speed)
                    .keywords(&["sensitivity"]),
                )
                .setting(
                    Setting::choice("Acceleration", "input.touchpad.accel-profile", |c| {
                        accel_profile(c.input.touchpad.accel_profile)
                    })
                    .option(None, "Default")
                    .option(Some("adaptive"), "Adaptive")
                    .option(Some("flat"), "Flat"),
                )
                .setting(
                    Setting::switch("Left-Handed", "input.touchpad.left-handed", |c| {
                        c.input.touchpad.left_handed
                    })
                    .style(BoolStyle::Presence)
                    .keywords(&["swap buttons"]),
                )
                .setting(
                    Setting::switch("Disable While Typing", "input.touchpad.dwt", |c| {
                        c.input.touchpad.dwt
                    })
                    .style(BoolStyle::Presence)
                    .keywords(&["palm", "dwt"]),
                )
                .setting(
                    Setting::planned("Disable While Using Trackpoint", "input.touchpad.dwtp")
                        .keywords(&["trackpoint", "dwtp"]),
                )
                .setting(
                    Setting::switch(
                        "Disable With Mouse",
                        "input.touchpad.disabled-on-external-mouse",
                        |c| c.input.touchpad.disabled_on_external_mouse,
                    )
                    .style(BoolStyle::Presence)
                    .keywords(&["external mouse"]),
                ),
        )
        .group(
            Group::new("Clicking")
                .setting(
                    Setting::switch("Tap to Click", "input.touchpad.tap", |c| {
                        c.input.touchpad.tap
                    })
                    .style(BoolStyle::Presence)
                    .expands(vec![
                        Setting::switch("Tap and Drag", "input.touchpad.drag", |c| {
                            c.input.touchpad.drag.unwrap_or(true)
                        })
                        .style(BoolStyle::Arg),
                        Setting::switch("Drag Lock", "input.touchpad.drag-lock", |c| {
                            c.input.touchpad.drag_lock
                        })
                        .style(BoolStyle::Presence),
                    ]),
                )
                .setting(
                    Setting::choice("Secondary Click", "input.touchpad.click-method", |c| {
                        c.input.touchpad.click_method.map(|method| match method {
                            ClickMethod::ButtonAreas => "button-areas",
                            ClickMethod::Clickfinger => "clickfinger",
                        })
                    })
                    .option(None, "Default")
                    .option(Some("clickfinger"), "Two Fingers")
                    .option(Some("button-areas"), "Corner")
                    .keywords(&["right click", "click method"]),
                )
                .setting(
                    Setting::planned("Two-Finger Tap", "input.touchpad.tap-button-map")
                        .keywords(&["right click", "middle click", "tap button map"]),
                )
                .setting(
                    Setting::planned("Middle-Click Emulation", "input.touchpad.middle-emulation")
                        .keywords(&["middle button"]),
                ),
        )
        .group(
            Group::new("Scrolling")
                .setting(
                    Setting::switch("Natural Scrolling", "input.touchpad.natural-scroll", |c| {
                        c.input.touchpad.natural_scroll
                    })
                    .style(BoolStyle::Presence)
                    .keywords(&["reverse", "invert"]),
                )
                .setting(
                    Setting::choice("Method", "input.touchpad.scroll-method", |c| {
                        c.input.touchpad.scroll_method.map(|method| match method {
                            ScrollMethod::NoScroll => "no-scroll",
                            ScrollMethod::TwoFinger => "two-finger",
                            ScrollMethod::Edge => "edge",
                            ScrollMethod::OnButtonDown => "on-button-down",
                        })
                    })
                    .option(None, "Default")
                    .option(Some("two-finger"), "Two Fingers")
                    .option(Some("edge"), "Edge")
                    .option(Some("on-button-down"), "Button")
                    .option(Some("no-scroll"), "Off")
                    .keywords(&["two finger", "edge scrolling"]),
                )
                .setting(
                    Setting::planned("Scroll Speed", "input.touchpad.scroll-factor")
                        .keywords(&["scroll factor"]),
                )
                .setting(
                    Setting::planned("Pinch Sensitivity", "input.touchpad.pinch-sensitivity")
                        .keywords(&["zoom", "gesture"]),
                ),
        )
}
