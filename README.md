> [!NOTE]
> **bento** is a fork of [niri](https://github.com/niri-wm/niri).
> Please don't report bento issues to the niri project.
> bento has no niri IPC socket: its own programs talk to it through `BENTO_SOCKET`, see [The socket](#the-socket).
> Config lives in `$XDG_CONFIG_HOME/bento/config.kdl`.

<h1 align="center">bento</h1>
<p align="center">A Wayland compositor with scriptable tiling, based on niri</p>
<p align="center">
    <a href="https://github.com/faetalize/bento/blob/main/LICENSE"><img alt="GitHub License" src="https://img.shields.io/github/license/faetalize/bento"></a>
</p>

## About

bento is a fork of niri but with changes that don't necessarily follow the original author's vision. Please do not open issues on the original repository if you face any issues using bento.

This repo follows a more permissive development stride, and thus may be less stable than niri. Caaaareful. Kay?

This README covers what's specific to bento. For everything else, see [niri's documentation](https://niri-wm.github.io/niri/).

## Features

- Everything niri has, except that tiling is done by a layout engine
- Layout engines are JavaScript files that decide how a whole workspace behaves: where windows go, which window has focus, where the view points and what actions do. Point the config at one, and bento reloads it as you edit it. See [Layout engines](#layout-engines), and start from the [template](resources/layouts/examples/template.js) to write your own
- Engines run in a sandbox, with no access to files or the network, so you can try ones other people share
- Three engines ship with bento:
  - `bento`, the default: a grid of cells, 12 rows tall by default, that scrolls sideways. Windows cover rectangles of cells, push each other aside, and slide left with gravity. See [The bento engine](#the-bento-engine)
  - `niri`: niri's scrollable columns. See [The niri engine](#the-niri-engine)
  - `windows11`: overlapping windows that snap to halves and quarters, with Snap Assist, an Alt+Tab switcher and minimizing, the way Windows 11 manages windows. See [The windows11 engine](#the-windows11-engine)
- Support for more experimental Wayland protocols

## Installing

bento has no packages, so you need to build it from source.

First, install the dependencies for your distribution.

- Ubuntu 24.04:

    ```sh
    sudo apt-get install -y gcc clang libudev-dev libgbm-dev libxkbcommon-dev libegl1-mesa-dev libwayland-dev libinput-dev libdbus-1-dev libsystemd-dev libseat-dev libpipewire-0.3-dev libpango1.0-dev libdisplay-info-dev
    ```

- Fedora:

    ```sh
    sudo dnf install gcc libudev-devel libgbm-devel libxkbcommon-devel wayland-devel libinput-devel dbus-devel systemd-devel libseat-devel pipewire-devel pango-devel cairo-gobject-devel clang libdisplay-info-devel
    ```

Next, get latest stable Rust: https://rustup.rs/

Then, build bento with `cargo build --release`.
For the settings app, also install libadwaita (`libadwaita-1-dev` on Ubuntu, `libadwaita-devel` on Fedora) and build it with `cargo build --release -p bento-settings`.
For bento-services, the program behind the shell, also install GTK 4, libsoup 3 and PulseAudio's client library (`libgtk-4-dev`, `libsoup-3.0-dev` and `libpulse-dev` on Ubuntu, `gtk4-devel`, `libsoup3-devel` and `pulseaudio-libs-devel` on Fedora) and build it with `cargo build --release -p bento-services`.

Check Cargo.toml for a list of build features.
For example, you can replace systemd integration with dinit integration using `cargo build --release --no-default-features --features dinit,dbus,xdp-gnome-screencast`.

> [!WARNING]
> Do NOT build with `--all-features`!
>
> Some features are meant only for development use.
> For example, one of the features enables collection of profiling data into a memory buffer that will grow indefinitely until you run out of memory.

The repository also has a flake, inherited from niri, with a devshell that provides the required dependencies.
Run `nix develop`, then build bento with `cargo build --release`.

Put the files in the directories indicated in the table below.
These may vary depending on your distribution.

| File | Destination |
| ---- | ----------- |
| `target/release/bento` | `/usr/local/bin/` |
| `resources/bento-session` | `/usr/local/bin/` |
| `resources/bento.desktop`  | `/usr/local/share/wayland-sessions/` |
| `resources/bento-portals.conf` | `/usr/local/share/xdg-desktop-portal/` |
| `resources/bento.service` (systemd) | `/etc/systemd/user/` |
| `resources/bento-shutdown.target` (systemd) | `/etc/systemd/user/` |
| `resources/xdg-desktop-portal-graphical-session.conf` (systemd) | `/etc/systemd/user/xdg-desktop-portal.service.d/graphical-session.conf` |
| `resources/dinit/bento` (dinit) | `/etc/dinit.d/user/` |
| `resources/dinit/bento.target` (dinit) | `/etc/dinit.d/user/` |
| `target/release/bento-settings` (settings app) | `/usr/local/bin/` |
| `target/release/bento-services` (shell's services) | `/usr/local/bin/` |
| `resources/io.github.faetalize.bento.Settings.desktop` (settings app) | `/usr/local/share/applications/` |
| `resources/polkit/50-bento-time-zone.rules` (automatic time zone) | `/etc/polkit-1/rules.d/` |
| `resources/geoclue/90-bento.conf` (automatic time zone) | `/etc/geoclue/conf.d/` |

Doing this will make bento appear in GDM and other display managers.

The last two let the automatic time zone work by itself: without the first, each new time zone asks for an admin's password, and without the second, GeoClue may not let bento find where you are, unless another agent of GeoClue's runs, like its demo one.

The portal drop-in keeps xdg-desktop-portal from starting between sessions, when something on the bus asks for it after you log out and before bento has set `XDG_CURRENT_DESKTOP`. Started then, it can't find bento's portals, so screencasting fails for the whole next session.

`bento.service` and the dinit service start `bento` by name rather than by full path, so put it in `/usr/local/bin/` or `/usr/bin/` where they'll find it.

### What bento uses

Besides what it's built with, bento needs these to run:

- A Vulkan driver, which the built-in shell draws with.
- GTK 4.18 and libadwaita 1.7, for the settings app, and GTK 4.14, for bento-services.
- xdg-desktop-portal, with its GNOME and GTK portals, for screencasting and file pickers.
- systemd or dinit, and logind.

The rest are optional: without one, what it's for is left out.

| What | For |
| ---- | --- |
| [xwayland-satellite](https://github.com/Supreeeme/xwayland-satellite) | X11 apps |
| PipeWire's PulseAudio server, or PulseAudio | The volume and its keys, the sound devices, the apps' own volumes and the volume indicator |
| `paplay`, from PulseAudio's tools, or PipeWire's `pw-play` | Notification sounds |
| A sound theme, like sound-theme-freedesktop | The sounds apps pick for their notifications by name |
| PipeWire's `pw-metadata`, with WirePlumber | Telling which apps are kept on a device, and making one follow the default again |
| PipeWire's `pw-dump` and `pw-cli` | Telling which app is behind a screencast or a camera that's PipeWire's, and stopping its camera |
| PipeWire's combine-stream module | Combined outputs |
| PipeWire's filter-chain module | The equalizer, and combined outputs' lows and highs and delays |
| NetworkManager | The network's status and Wi-Fi |
| BlueZ | Bluetooth |
| UPower | The battery |
| power-profiles-daemon | The power mode |
| `ddcutil` | Monitors' brightness, over DDC/CI, in the control center, Settings → Displays and with the brightness keys |
| [`fd`](https://github.com/sharkdp/fd) | Finding files in the launcher and the start menu |
| [waytator](https://github.com/faetalize/waytator) | Screenshots and screen recordings, where no screenshot tool or screen recorder is set |
| A file manager with `org.freedesktop.FileManager1`, like Files | Showing a file in its folder |
| AccountsService | The account's name and picture in the settings app and the start menu, which has the system's name and `~/.face` without it |
| polkit | bento's password prompt, for apps that need admin rights |
| systemd's `timedated` and `localed`, or others that serve their D-Bus names | Setting the date, the time zone, the language and the formats in Settings → Time & Region |
| GNOME's gsettings-desktop-schemas | The light or dark style, the clock's 12 or 24 hours, the first day of the week and the automatic time zone |
| GeoClue | The automatic time zone, which Open-Meteo looks up from where you are, to about a kilometre |
| gnome-keyring or oo7-portal | The secrets portal |

Tools made for niri run the `niri` command, so link it to bento.
This also keeps them working if you have niri installed, since an older `niri` client can't read newer events:

```sh
sudo ln -s /usr/local/bin/bento /usr/local/bin/niri
```

## Starting bento

After installing, start bento from your display manager like GDM.
Press <kbd>Super</kbd><kbd>T</kbd> to run a terminal ([Alacritty](https://github.com/alacritty/alacritty)) and <kbd>Super</kbd><kbd>D</kbd> to open the shell's launcher.
Press <kbd>Super</kbd><kbd>Shift</kbd><kbd>/</kbd> to see the important hotkeys, and <kbd>Super</kbd><kbd>Shift</kbd><kbd>E</kbd> to exit bento.

If you're not using a display manager, you should run `bento-session` (systemd/dinit) or `bento --session` (others) from a TTY.
The `--session` flag will make bento import its environment variables globally into the system manager and D-Bus, and start its D-Bus services.
The `bento-session` script will additionally start bento as a systemd/dinit service, which starts up a graphical session target required by some services like portals.

> [!WARNING]
> Running bento directly from a TTY means that exiting or crashing bento will put the user straight into an unlocked shell prompt.
> Set up a display manager to avoid this.

You can also run `bento` inside an existing desktop session.
Then it will open as a window, where you can give it a try.
Note that this windowed mode is mainly meant for development, so it is a bit buggy (in particular, there are issues with hotkeys).

If you get a black screen, or run bento on an NVIDIA GPU, in a virtual machine or on Asahi, see [niri's Getting Started](https://niri-wm.github.io/niri/Getting-Started.html).
Its advice applies to bento, with `~/.config/bento/config.kdl` in place of niri's config path.

### Updating without logging out

After building or installing another version of bento, restart onto it from inside the session:

```sh
bento msg action restart /usr/local/bin/bento
```

Apps keep running, with their windows where they were, and the clipboard and its history stay.
Open menus and other popups close.

- The path must be absolute, and the binary can be anywhere.
- The other build can be older or newer, as long as it can read what this one hands over. bento checks that first and carries on as it is if it can't, with the reason in its log.
- It works on Linux, in a session bento got from logind. bento refuses while the screen is locked, or when it runs on libseat.
- It's for restarts you ask for: apps don't outlive a crash of bento.

### Coming from niri

bento reads niri's config format, but what belongs to niri's way of tiling isn't bento's: column widths, centering, tabbed columns, the tab indicator, the insert hint, window rules that size new windows, and binds to column actions like `focus-column-left`.
Those are the `niri` engine's now, and live in its own file, `~/.config/bento/engines/niri.kdl`.
A converter moves them there:

```sh
bento migrate-from-niri
```

It reads `~/.config/niri/config.kdl`, or the path you give it, and writes `~/.config/bento/config.kdl` and `engines/niri.kdl`, with `tiling { layout "niri" }` set.
Files that already exist are kept next to the new ones, with `.before-migration` added to their names.
Everything else in your config stays as you wrote it, comments included.
The `layout {}` of an `output` or a `workspace` moves too, to an `output` or `workspace` block of the engine's file, and so do gradients and a window rule's `tab-indicator`, niri's window switcher, `recent-windows`, and `gestures { dnd-edge-view-scroll }`.
A window rule's `default-column-width` and `default-window-height` also set the size a window opens at when it opens floating, as they did in niri, so they stay in the main config as that rule's `default-floating-size`.
What can't be converted is dropped and listed when it finishes: window rules with `is-active-in-column` (no engine has it), binds to actions bento doesn't have, and floating sizes bigger than the working area.
It doesn't follow `include`s, so move those by hand.
Run `bento validate` after it.

bento Settings does the same from the Engine page, under "Migrate from niri…", and shows what couldn't be converted before it writes anything.

When a session starts, bento links `~/.config/niri` to `~/.config/bento` if nothing is at that path, so tools that edit niri's config change bento's.
A real `~/.config/niri` stays untouched, and bento won't see what tools write there.
After linking, niri itself can't run from that config if it uses anything specific to bento, like `tiling {}`.

### The shell

bento's shell is the desktop around the workspaces, which bento draws itself: a glass bar along the top of each monitor with the workspaces, the clock, the tray and the status icons, and the calendar, quick settings, notifications and the on-screen indicators that grow out of it.
`shell-action "toggle-launcher"` opens its launcher; the default config binds it to <kbd>Super</kbd><kbd>D</kbd>.
The default config turns it on:

```kdl
shell {
    built-in
}
```

What it shows, like the sound, the network, the battery, notifications and the tray, comes from `bento-services`, a program bento starts and starts again if it exits, so keep it installed.
See [bento's own shell](#bentos-own-shell) for the shells bento has and how to write your own.

A shell program can be named instead, or as well, and bento starts it, and starts it again if it exits:

```kdl
shell "my-shell"
```

bento hands a shell program a Wayland connection of its own, through `WAYLAND_SOCKET`. On that connection only, the `bento_shell_v1` protocol (`resources/bento-shell-v1.xml`) gives the shell the `shell-action` binds, like `toggle-launcher`, and glass: the shell gives bento rounded shapes for each of its surfaces, and bento refracts, blurs and lights what's behind them, melting shapes that come close into one piece. bento's own shell draws its surfaces at depths: each surface's `z` is one, drawn over those behind it, its glass melting only with the glass at its depth and blurring what's behind it, so a menu over the bar is apart from the bar's glass and blurs it.
Without a `shell` section, bento draws no shell and starts none.

`shell "bento-shell"`, which named bento's shell before bento drew its own, is deprecated: bento doesn't start that program any more, and draws its own shell instead, unless `built-in false` turns it off.

### Other desktop shells

bento sets `XDG_CURRENT_DESKTOP=bento:niri`, so portals and tools that look for niri find it, but it has no niri IPC socket.
Desktop shells made for niri, such as [DankMaterialShell](https://github.com/AvengeMedia/DankMaterialShell) and [Noctalia](https://github.com/noctalia-dev/noctalia-shell), lose what they read from that socket.
Shells get the basics from Wayland protocols: `ext-workspace`, foreign-toplevel and output management.

To run one instead of bento's, name it with `shell` and leave out `built-in`, or remove the `shell` section and start it with `spawn-at-startup`.

The volume, brightness, keyboard backlight and media keys still work then, so keep `bento-services` installed: bento runs it as `bento-services --no-shell` for them, which takes nothing the other shell has, like the notifications or the tray.
To show what the keys changed, a shell subscribes to the `brightnessChanged`, `keyboardBacklightChanged` and `volumeChanged` events, see [The socket](#the-socket).

### Settings

Bento Settings is a GTK app for changing bento's settings without editing the config.
Run `bento-settings`, or `bento-settings engine` to open a page directly, or `bento-settings --search gaps` to search.

It edits `~/.config/bento/config.kdl` and the layout engine's own file in place, and changes only the values you set, so your comments and layout stay as they are. A section bento reads from a file the config includes, like a monitor's `output` block, is changed in that file.
Its Displays page arranges the monitors by dragging them and sets each one's mode, scale, orientation and variable refresh rate in its `output` block; a change that could leave a monitor unusable is undone after 20 seconds unless it's kept. Its Brightness slider sets a laptop's backlight, or a monitor over DDC/CI with `ddcutil`, as the control center does, and says why when a display can't be set.
Its Startup Apps page, under Apps, lists what starts with bento, by kind: XDG autostart, the `.desktop` files in `~/.config/autostart` and `/etc/xdg/autostart` that start in bento, which any desktop starts; Bento autostart, the config's `spawn-at-startup` lines; and Bento shell autostart, its `spawn-sh-at-startup` lines. Adding one takes an app, a command, or a `spawn-at-startup` line pasted from a program's docs for niri, and picks the kind the line is. Removing one the system also has hides it with `Hidden=true` in `~/.config/autostart`, so the system's doesn't start in its place.
Its Clipboard Access page, under Apps, lists the Flatpak apps that can read and set the clipboard without being focused, as the config's `clipboard { allow-control "me.proton.Pass" }` lines name them by their Flatpak id. Sandboxed apps can't otherwise, and password managers like Proton Pass need it to copy at all. An app gets it the next time it opens.
Its Environment Variables page, under System, lists every variable programs start with and where each value is set, tagged by who gets it: Bento, the config's `environment {}`, for apps bento opens; Session, `~/.config/environment.d`, for the whole login in any desktop; and System, `/etc/environment`, for every user, which asks for the password. A drawing at the bottom shows how they nest: inner ones inherit everything from outer ones and override conflicting values. Variables that shell files like `~/.bashrc` export are shown with the shell's name and opened in your editor, never changed.
Its Binds page lists every action, bento's, the engine's and the shell's, in General, Engine and Shell tabs, each with its binds: it records new chords by pressing them, gives each bind its own settings, turns an action off, and resets it to its defaults. Search filters every tab at once, and each tab counts what it shows. Binds from included files are shown but left alone.
It checks every change with bento's own parser before saving, and bento applies it right away.

### Binds

A bind is a chord, like <kbd>Mod</kbd><kbd>T</kbd>, that runs an action, like `spawn "foot"`, with settings of its own, like working on the lock screen.
A chord runs one action, and an action can have any number of binds.
Actions come with default binds from whoever has them: bento's own with bento, an engine's with the engine, and the shell's with its modules, and <kbd>Mod</kbd><kbd>Shift</kbd><kbd>/</kbd> shows the important ones.
Your `binds {}` holds only what you change: binds you give an action replace its default ones, and `unbind` turns one off, naming the action the way a bind writes it.

```kdl
binds {
    Mod+Return { spawn "foot"; }
    unbind { power-off-monitors; }
    unbind { shell-action "toggle-start-menu"; }
}
```

The volume, brightness, keyboard backlight and media keys run bento's own actions, `volume-up`, `volume-down`, `toggle-mute`, `toggle-mic-mute`, `brightness-up`, `brightness-down`, `keyboard-backlight-up`, `keyboard-backlight-down`, `toggle-keyboard-backlight`, `media-play-pause`, `media-next`, `media-previous` and `media-stop`, which need nothing else installed; their default binds work on the lock screen too, and `allow-when-locked=true` does the same for a bind of your own: `Mod+P allow-when-locked=true { media-play-pause; }`.
The brightness keys change the focused monitor, or the laptop's panel where that monitor can't be set, and the media keys work the player that's playing, or the first, as the control center shows it.
A volume or brightness key goes 5% at a time, and `step=10` changes it: `XF86AudioRaiseVolume { volume-up step=10; }`.
The keyboard's backlight goes by its steps too, and by one of its levels at least, since most have only a few. `toggle-keyboard-backlight`, on `XF86KbdLightOnOff`, turns it off, and back on as bright as it was.
`toggle-touchpad`, on `XF86TouchpadToggle`, turns the touchpad off and back on.

### Screenshots and recordings

Your own tools take screenshots and record the screen: `screenshot`, on <kbd>Print</kbd>, runs the screenshot command, and `toggle-screen-recording`, on <kbd>Ctrl</kbd><kbd>Shift</kbd><kbd>Alt</kbd><kbd>R</kbd>, runs the screen recording command. The control center's buttons run the same. Settings → System → Capture sets them, as commands run with `sh`.
bento only runs the recording command, on every press: the command starts a recording, or stops the one going. waytator does that when it's run again; for a recorder that doesn't, a line can:

```kdl
screenshot-tool "flameshot gui"
screen-recorder "pkill -INT -x wf-recorder || wf-recorder -f ~/Videos/recording.mp4"
```

Where one isn't set, [waytator](https://github.com/faetalize/waytator) does it if it's installed, as `waytator --screenshot` and `waytator --record`; with neither, the key opens Settings → System to set one.

bento's own screenshot code is deprecated: `screenshot-screen`, `screenshot-window`, and `screenshot` with a `path`, which opens bento's own screenshot screen, still work, and say so in the log. bento's default binds don't use them, so <kbd>Ctrl</kbd><kbd>Print</kbd> and <kbd>Alt</kbd><kbd>Print</kbd> are unbound unless your config binds them.
The control center's `screenshot-command` and `record-command` in the shell's settings file are deprecated too: bento moves them to `screenshot-tool` and `screen-recorder` in the config as it starts, where the config has none, and takes them and the control center's capture notifications out of the shell's file.

The engine's binds are changed in its own file the same way, see [Layout engines](#layout-engines).
A chord binds of different owners claim goes to the shell's, then the engine's, then bento's, since those are only there while they run; `bento validate` and Settings say which chords are taken.
Settings → Binds does all of this, and resets an action to its defaults.

### The current monitor

Actions on workspaces, the shell's actions, and new windows go to the current monitor: the one the pointer last came onto or was used on, or the one that last got the focus, whichever was later.
So with the pointer on another monitor, scrolling through workspaces goes through that monitor's, the start menu opens there, and so do apps. An app bento starts opens on the monitor it was started on, when it supports activation tokens.

The pointer doesn't take the focus with it: the keyboard stays in its window, and actions on windows, the engine's actions and `focus-monitor-left` and the like go by that.
When the focus goes to another monitor by a key, the pointer comes along to its middle. `input { warp-mouse-to-focused-monitor false }` leaves it where it is, and the monitor is current all the same; `warp-mouse-to-focus` still moves it to the focused window.
Other programs' panels that don't name a monitor, like `fuzzel`, open on the focused one, where they can get the keyboard.
`bento msg monitors` says which one is current.

### Wallpaper

bento can draw a wallpaper itself, without a separate tool like swaybg:

```kdl
layout {
    background-image "~/Pictures/wallpaper.jpg"
}
```

It fills each monitor, cropped to fit, and takes the place of `background-color`.
Set it per monitor with a `layout {}` section inside `output`.
A shell's own wallpaper draws above it, so turn that off to see bento's; in Noctalia, run `noctalia msg config-set wallpaper.enabled false`.

### Glass

What bento blurs behind windows, layer surfaces and popups, whether a `background-effect` rule asks for it or the app does, is glass: blurred, bent like through a lens near its rounded edges, with the edges catching the light.
The `blur {}` section sets it for everything, and the even blur, without glass's edge, is the `plain` material:

```kdl
blur {
    material "glass" // or "plain"
    passes 2     // with offset, how far the blur reaches, about offset × 2^passes
    offset 2.05  // 0 doesn't blur at all; above about 3 a pass ghosts, so add a pass instead
    noise 0.01
    saturation 1.15
    shade 0.7    // how far what's blurred is taken towards the window colour, so text on it
                 // reads over any wallpaper; bento follows the desktop's light or dark style
    shade-dark "#222226"  // the window colour in dark style, libadwaita's
    shade-light "#fafafb" // and in light style

    // How glass bends and lights what's behind it.
    glass {
        bezel 20             // how far in from its edge it curves, in logical pixels
        thickness 40         // how tall it is, in logical pixels
        refractive-index 1.5 // 1 doesn't bend at all
        dispersion 0.14      // how much more red bends than blue
        reflection 0.5       // how much it reflects where it's seen edge on, at its very edge
        sheen 0.6            // how shiny it is, from rough 0 to polished 1
        color "#f0f7f4"      // the colour light takes on through it, deeper towards the edge;
                             // its alpha is how strong, so "#ffffff00" is clear
        // follow-accent     // take on the desktop's accent colour instead, faintly
        pattern "smooth"     // or "reeded", "hammered" or "frosted", pressed into the top
        pattern-depth 0.5    // how deep the pattern is, from flat 0 to 1
        pointer-light 0.5    // how bright the light the pointer carries is, 0 for none

        // The lights it catches, up to four, far away like the sun. Any lights given replace
        // this one; `off` keeps a light without it shining.
        light {
            intensity 0.6    // how bright its reflection is, and how much it shades the bezel
            angle 315        // where it comes from, clockwise from the top
            height 40        // how high it is, from 0 along the screen to 90 straight above
            size 0.35        // how big it looks, from a point 0 to a broad window 1
        }
    }
}
```

Every setting left out keeps its default, shown here.

To work on the glass shader itself, point bento at a copy of it; bento compiles it again whenever the file changes, and keeps the one before when it doesn't compile:

```kdl
debug {
    glass-shader "~/Source/bento/src/render_helpers/shaders/glass.frag"
}
```

### bento's own shell

bento draws its own shell: islands of glass along the top of each output, or a taskbar. Shells are written in TSX with [Solid](https://www.solidjs.com), with styles as CSS written in objects; bento compiles them itself as it loads them, so there's nothing to install or build. It's on in the default config, and Use Bento Shell on the Shell page of bento Settings turns it on or off, as `built-in` does in the config:

```kdl
shell {
    built-in
    script "unix" // or "windows"
    // or a shell of your own, wherever you keep it, with the file of its settings and binds:
    // script "~/src/my-shell.tsx" settings="~/.config/bento/shells/my-shell.kdl"
}
```

bento has two shells: `unix`, the islands, and `windows`, laid out like Windows 11's, with a taskbar along the bottom, in the middle or on the left, with apps pinned to it in the order they're dragged to, a start menu, live previews of windows, quick settings and a notification center. They're chosen on the Shell page of bento Settings, which also makes a copy of one, saved wherever you like, to start a shell of your own from; bento's own aren't edited in place. Picking a shell of your own there asks where its settings come from: Start Fresh makes an empty file in `~/.config/bento/shells/`, and Use a Backup… takes one you have, wherever it is. Either way the config names it next to the shell, and what you set under that shell stays in its file. A shell's default export is its root component. It uses bento's modules with `bento:modules/<name>`, like `bento:modules/clock`, which are always bento's own; a module of your own is a file of your own, imported by its path, like `import Clock from "./my-clock"`, and yours to keep up. bento loads the shell again whenever one of its files changes.

The unix shell's launcher and the windows shell's start menu find apps and files as you type, apps first, then files and folders in your home folder by their names, leaving out hidden ones and what git ignores. Finding files needs [`fd`](https://github.com/sharkdp/fd); without it they find apps alone. Type `/` anywhere, or press the Files pill, to search files and folders alone. Up and Down go through what's found, Tab goes to the next kind, Enter opens, Ctrl+Enter shows a file in its folder, and Escape empties the field before it closes. Settings → Shell → Search says whether files are found along with apps, which folders are searched, the home folder unless you change it, with none meaning files aren't found, and which are left out; a folder in one left out is still searched when it's listed itself.

The windows shell's start menu shows the apps pinned to it, then the files opened lately, as apps tell GTK. A right click on an app, pinned, in All apps or found by typing, pins it to the start menu or the taskbar, and one on a file found opens it or shows it in its folder. Dragging a pinned app moves it, and dropping it on another makes a group of the two, or puts it in that group; a click opens a group, where its name is changed and an app dragged out of it leaves it, and a right click renames it, ungroups it or unpins it. All apps lists every app under its letter, with the letters down the side to jump to, and More lists the files opened lately with where they are. Along the bottom are you, with your picture, which opens your account in bento Settings, a button for each of your Documents, Downloads, Pictures, Music and Videos folders that's there, bento Settings and the power menu. Settings → Shell → Start Menu turns the files opened lately off and picks the folders, by their paths or by their standard names. Its pins are kept in `shell.kdl`:

```kdl
start-menu {
    pinned {
        app "firefox"
        group "Games" {
            app "steam"
            app "heroic"
        }
    }
}
```

On the windows shell's taskbar, an app's button has a mark under it for each of its windows, the long one for the window with the focus; past three windows, the last mark stands for the rest. The overview's button has a pip for each workspace of its monitor and the current one's name, "Workspace 2" when it has none. Scrolling over it goes through the workspaces, and resting on it shows previews of them, to click. A right click on it renames the current workspace or takes its name away. While the overview is open its icon is filled. The pips, the name, the previews and the scrolling each have a setting on the Shell page of bento Settings, under Overview Button, and so does showing the workspace's number in the icon, which is off by default:

```kdl
// ~/.config/bento/shell.kdl
overview {
    workspace-names false
    workspace-pips false
    hover-previews false
    scroll-to-switch false
    workspace-number true
}
```

Modules and shells declare their settings and actions in their `meta`, the way engines do, with their defaults. What you change is kept in the shell's file: `~/.config/bento/shell.kdl` for bento's own shells, shared by them, or the one the config names for a shell of your own. It has a block for each module and shell by its name, with its settings, and its binds in a `binds {}` that names its actions directly. Settings show in bento Settings only when they name its page, like the taskbar's height on the Shell page; pins and records are changed where they are.

Besides the types engines' settings have (see the engine's settings below), a module's setting can be a list of records: things with fields of their own, like the loadouts. It declares the name of each one's node, `item`, and its `fields`, declared as settings are, which can be records too. Each record is written as a child named `item`, with its fields of one value as properties and the others as children, written as settings are; a field that isn't written is its default, a record field is empty, and one without a default has to be written. The module reads them as a list of objects, and writes them back the same way. A list with a mistake in the file, like a misspelt field in one record, reads as its default, so `setSetting` refuses to write over it, and says why, until it's fixed, rather than lose the rest:

```ts
places: {
  type: "record",
  item: "place",
  fields: {
    workspace: { type: "string" },
    monitor: { type: "string" },
  },
},
```

Actions come with binds, like the start menu's `toggle-start-menu` on Mod alone and the clipboard's `toggle-clipboard` on Mod+V. Settings → Binds lists the running shell's in its Shell tab, by module, and binds of your own replace an action's:

```kdl
// ~/.config/bento/shell.kdl
taskbar {
    pinned "firefox" "org.gnome.Nautilus"
}

clipboard {
    binds {
        Mod+Shift+V { toggle-clipboard; }
    }
}
```

A shell program outside bento gets binds too, by name with `shell-action` in the main config's `binds {}`, with what the action takes after its name.

What a shell can use, an editor shows: bento keeps a copy of its modules, its shells and their types in `~/.local/share/bento/shell/`, with a `tsconfig.json` there. bento writes nothing next to your files, so for completion, put a `tsconfig.json` next to your shell that extends bento's and includes its types, with your home folder's path:

```json
{
  "extends": "/home/you/.local/share/bento/shell/tsconfig.json",
  "include": ["**/*", "/home/you/.local/share/bento/shell/types"]
}
```

Every shell, bento's own and yours, also has `placed` in its block: where it shows modules' components, which bento keeps for every module without the module or the shell doing anything. A component goes by its module and its name, like `loadouts.LoadoutPill` or `workspaces.Minimap`, as the module exports it; `monitors` keeps it to some monitors, all of them unless it names some, and `shown=false` hides it everywhere. Hiding one takes it out of the shell, along with what it opens, like the launcher; its module's actions that need nothing shown still work, like `load-loadout` with the loadouts' pill hidden. A shell written with a setting of its own called `placed` keeps it, and goes without bento's. For the unix shell:

```kdl
// ~/.config/bento/shell.kdl
unix {
    placed {
        component name="loadouts.LoadoutPill" {
            monitors "DP-3"
        }
        component name="workspaces.Minimap" shown=false
    }
}
```

A component on no monitor, like the launcher, which follows the focus, is only shown or hidden.

Settings → Shell → Components does the same: it lists the components the running shell places, each with a switch to show or hide it and, with more than one monitor, the monitors it shows on. It lists what the shell shows as it loads, the parts of other parts too, like the tray and the output switcher in the unix shell's status island, but not what only comes as a panel opens; the widgets everything is built of, `bento:modules/ui`'s, aren't listed, though `placed` can still place them. A component outside the shell's surfaces is on the monitor it's given, as the windows shell gives each monitor's toasts theirs, and the launcher, which follows the focus, is only shown or hidden. What `placed` names that the shell doesn't show now, like the tray while the status island holding it is hidden, is listed too, so that it can be shown again. While `placed` has something the page can't read, the page leaves it as it is and says so.

`bento msg shell` prints the running shell's settings and actions.

A call the shell spends more than 200 ms of CPU time on, like a script stuck in a loop, is cut off, and bento starts the shell over, since the call left it half-way through; time a busy machine keeps bento waiting doesn't count. `reload-shell`, on <kbd>Mod</kbd><kbd>Shift</kbd><kbd>Escape</kbd>, starts it over when you ask, and lets go of the keyboard should the shell ever keep it; it's `bento msg action reload-shell` from a terminal.

A shell program named with `shell "…"` keeps running alongside it.

To work on bento's own shell and its modules, point bento at their folder; each file there is read in place of the one built in with its path, like `modules/ui.tsx`, and they're loaded again whenever they change:

```kdl
debug {
    shell-scripts "~/Source/bento/resources/shell"
}
```

The left island shows the workspaces and a minimap of the one on screen: its tiles where they sit, with the part the view shows marked. Scrolling anywhere over the minimap's pill, the island's whole height, moves the focus along the columns, and a click there focuses the window nearest to it. While every window of the workspace is fully on screen there's nothing past the view to show, so each monitor's minimap goes, once the pointer isn't on it, and comes back as soon as one isn't. A right click on a workspace renames it or takes its name away.

After them comes the loadouts' pill. A loadout is workspaces that go together, one on each monitor, like `Main` on DP-2 with `Comms` on DP-3, shown together in one go: each of its workspaces is moved to its monitor and shown there, and one that's missing is made, by naming the empty workspace at the end of its monitor. The focus stays on the monitor you were on. The pill names the loadout on screen, if one is. With the pointer on it, the pinned ones come out after it, to load with a click; what's under the pointer never moves, and the one picked takes the place of what showed. A right click loads one with its workspaces the other way around across its monitors. Shown that way, it's still named on the pill and checked in the list, with a swap mark, and a right click on the pill puts it back as it's saved. A click on the pill opens the island into all of them, the one on screen checked, where Save Current keeps what the monitors show now as a new one, naming the workspaces that have no name after it, the pin pins one, and a right click loads one swapped, saves what the monitors show now into it, renames it or removes it. They're kept in `shell.kdl`, by their workspaces' names, and `load-loadout` loads one from a bind:

```kdl
// ~/.config/bento/shell.kdl
loadouts {
    saved {
        loadout name="main" pinned=true {
            places {
                place workspace="Main" monitor="DP-2"
                place workspace="Comms" monitor="DP-3"
            }
        }
    }
    binds {
        Mod+F1 { load-loadout "main"; }
        Mod+Shift+F1 { load-loadout "main" true; }
    }
}
```

The middle island is the clock, and opens into the calendar, with the weather where you are. Settings → Time & Region sets the place, by its name or its coordinates, and, while the shell has the clock, Celsius or Fahrenheit (`clock { fahrenheit true }` in the shell's settings). The weather and the search for places come from [Open-Meteo](https://open-meteo.com), which gets the place's coordinates and what you search for, and with the automatic time zone on, where the computer is, to about a kilometre:

```kdl
location {
    name "Reykjavik, Iceland"
    latitude 64.1355
    longitude -21.8954
}
```

The clock and the calendar write dates in the language and the way of your system's region (`LC_TIME`, or `LANG`), in both of bento's shells. Settings → Time & Region sets that, the 12 or 24-hour clock, the first day of the week and the time zone, for every app and not only the shell.

The right island is the status, and opens into the control center, laid out like a phone's quick settings:

- Along the top, buttons for a screenshot, a screen recording, bento's settings and the power menu (suspend, and restart, power off and log out, which ask for a second click).
- The volume, and the brightness of that monitor (a laptop's backlight, and monitors over DDC/CI, which needs `ddcutil`). Their arrows open the sound page and every display's brightness. Under them is the keyboard's backlight, where there's one, which stops at each of its levels; a click on its icon turns it off and back on.
- Tiles for Wi-Fi (NetworkManager), Bluetooth (BlueZ), Do Not Disturb, the dark style, the power mode (power-profiles-daemon), the microphone and the touchpad. A tile only shows when its service runs, or its device is there; a click switches it, and its arrow opens a page: Wi-Fi joins networks, asking for a new one's password, and a saved one's again when joining it fails, as when it changed (networks that sign in with a username are joined elsewhere, like nmcli), and Bluetooth connects devices and pairs nearby ones that need no code.
- What's playing, from any app that says so over MPRIS. Where the player lets it, a bar shows how far it's gone, and pressing or dragging along it goes elsewhere; a slider sets the player's own volume; and a click on the cover or the title brings its window to the front. Firefox doesn't say when the volume is changed on the page itself, so the slider can be behind then.
- The notifications. A toast goes after a moment and its notification stays here until it's dismissed, unless the app marked it as transient. Each is a line of title and one of text, and one that's cut short has a button beside its close button that expands it, to read it in full, up to 1000 characters and 20 lines, where a toast only shows its beginning. At most four toasts show at once, and the count of the rest under them opens this. A toast's close button dismisses its notification, as does dragging it to the left or the right. With Do Not Disturb on, only critical notifications come as toasts.

The sound page shows the outputs, or the inputs by the switch at its top. Each device that's the default, or that an app plays on, is a card with its volume and the apps on it, each with its own volume; a click on an app's icon mutes it. The others are chips under the cards, and virtual ones nothing uses, like an effects app's, fold away under Other Devices. A click on a device makes it the default, and each output's pin, lit once it's pinned, pins it for the switcher, as its right click does.

Apps follow the default unless they're moved: dragging an app onto another device moves it there, and the sound server keeps it there from then on, which a small pin by its name says. Dropping it on the default's card, or "Follow Default" in its right click, makes it follow the default again. An app that picks its own device, like a chat app's microphone, moves too, until it opens its device again; one that says it can't be moved has a lock. Telling which apps are kept, and making them follow again, takes PipeWire with WirePlumber.

Combine, after the chips, makes one output out of several, to play on two pairs of speakers at once. A combined output is a device like the others, whose arrow opens its settings: its volume; whether the quicker outputs wait for the slowest by themselves, where the installed PipeWire can, and otherwise each output's delay keeps them together; and for each output, what it plays (the same as the rest, the front or the back of four channels, or the lows or the highs, split at 200 Hz) and the ratio between them: one bar split into a segment for each output, in whole percents, with a nub between each two to drag, or to turn the wheel over for a percent at a time. Under it is each output's effective volume: the combination's volume times its own. The ratio is the outputs' own volumes, so changing one on its card moves the bar too, and dragging it sets them, the biggest share at full. The data program keeps them in `~/.local/state/bento/combinations.json`, and runs each as a small PipeWire client of its own.

Each output has an equalizer of its own, behind the faders button on its card: ten bands an octave apart, up to 12 dB up or down, and presets. While it's on, what plays on the output goes through it, and the output's volume is the equalizer's, so the volume keys and the page agree. Equalizers are kept in `~/.local/state/bento/equalizers.json`.

The screenshot and screen record buttons run `screenshot` and `toggle-screen-recording`, the screenshot tool and the screen recorder, see [Screenshots and recordings](#screenshots-and-recordings).

The right island has three parts, with a faint line between each: the tray, quick things like the sound output switcher and the clipboard's button, and the status that opens the control center. While something uses the screen, a microphone or a camera, there's a fourth before them, the light of [what's in use](#whats-in-use).

The tray shows the status icons pinned to it, and the rest behind a chevron. A right click on an icon opens its app's menu, which pins the icon to the tray or takes it off.

A sound output can be pinned in the control center. While any are, the island has a button that switches to the next pinned output, and the shell's `switch-audio-output` does the same from a bind.

What a key changes shows for a moment at the bottom middle of the screen, in an indicator that grows out of nothing: the volume, also when a headset's knob changes it; the brightness; the keyboard's backlight, also when the laptop changes it itself, where its driver says so; the touchpad turned off or on; and Caps Lock and Num Lock. Settings → Shell → Components hides the ones you don't want. Volume, brightness and media keys, and Print, work while a panel is open, since the shell only holds the keys it types with.

The clipboard's button opens its history, and so does the shell's `toggle-clipboard`, on the current monitor, or, where the status island is hidden there, on the nearest one that shows it, and not at all when none does. It has what was copied, newest first, found by typing, and copied again with a click or Enter (Shift+Delete forgets one). Files copied, from a file manager or an app like waytator, are copied again as files, as the app offered them, though always as a copy, even if they were cut; they show their thumbnails where file managers made them, or their kind's icon, with their names, and several show the first and how many more, with a button to show each. Sandboxed apps, like Flatpaks, get them through the document portal, read only. It's kept for the session only, text in memory and pictures in the runtime directory, and what a password manager marks as secret isn't kept. When the app that copied something closes, its copy stays on the clipboard.

Notifications show their actions as buttons, and a click on one does its default action. The app gets an activation token with it, so it can bring its window forward.

A notification comes with a sound, a more urgent one when it's critical and none when it's low. An app can pick another, by its name in the sound theme (`sound-name`) or as a file (`sound-file`), or ask for silence (`suppress-sound`); one that can't be found or played leaves bento's own. The theme is GNOME's `org.gnome.desktop.sound theme-name`, and `freedesktop` for what it doesn't have. With Do Not Disturb on, only critical notifications sound, as only they show. One sound plays at a time, a critical one cutting in on the others, and a notification that keeps changing, like a download's, doesn't sound again for each change. Settings → Notifications turns the sounds off, which is this in the shell's settings:

```kdl
notifications {
    play-sounds false
}
```

When an app needs admin rights, like to change the system's settings, bento asks for the password itself, in the middle of the current monitor and over everything else. It says what's being asked, the command or action it's for, and who's asked, which a click or <kbd>Up</kbd> and <kbd>Down</kbd> change where more than one user can answer. <kbd>Enter</kbd> answers and <kbd>Escape</kbd> refuses. What else the system's login asks for, like a fingerprint or a one-time code, shows there too.

That needs polkit, which takes one program to ask for it in each session. bento waits 5 seconds after it starts, so one you start with the session, like polkit-gnome, stays the one that asks, and bento takes over if that one ends. Hiding `password-prompt.PasswordPrompt` in `placed`, or a shell of your own without it, leaves asking to another program too: add `<PasswordPrompt />` from `bento:modules/password-prompt` to your shell to have bento ask.

The shell's `edit-workspace` opens an editor for the focused workspace: it's renamed as you type, and the editor's buttons take its name away and put back the one it had. These have no binds by default; Settings → Binds gives them some.

A rule can pick the other material for some windows or surfaces:

```kdl
window-rule {
    match app-id="^org\.gnome\.Nautilus$"
    background-effect {
        material "plain"
    }
}
```

### What's in use

While something sees your screen, hears a microphone or has a camera, the shell shows an orange button with an icon for each: at the start of the unix shell's right island, and first of the areas at the end of the windows shell's taskbar. Over a fullscreen window, which hides it, a word at the bottom of the screen says so for a moment as it begins. A click on the button opens each app or program that does, with what it uses, since when, and a button that stops that one thing:

- **Stop** ends a screencast, or takes away a camera the app has through PipeWire. Several monitors shared at once stop together.
- **Mute** keeps the app from hearing the microphone, and leaves its icon, faint, to unmute it. The sound server remembers it for the app's next recording.
- **End App** and **End Process** are for what only stops with the program: a camera it opened itself, or a wlr-screencopy recording, like wf-recorder's. They ask first, then ask the program to quit; one that hasn't after a few seconds can be ended by force.

A camera counts as in use while a program has it open, as nothing says whether it's filming. A virtual camera doesn't count, but the program that feeds it does, for the real one. An app that takes screenshots over and over isn't casting the screen, so it doesn't show. A screencast PipeWire doesn't say the app of is an "Unknown App"'s.

What used them, when and for how long, is kept for 30 days in `~/.local/state/bento/privacy.jsonl`, which only you can read, whichever shell runs. A shared window is kept by its app, not its title. Settings → Privacy shows it all, clears it, and sets how long it's kept or turns it off, and Settings → Apps has each app's own on its page. It's this in bento's config:

```kdl
privacy {
    // disable-usage-history
    usage-history-days 30
}
```

### Default applications

If you install bento alongside GNOME or KDE and want to keep their default app associations (e.g. which image viewer or video player to use), symlink their `mimeapps.list` like so:

```
ln -s /usr/share/applications/gnome-mimeapps.list ~/.local/share/applications/bento-mimeapps.list
```

## The socket

bento's own programs, which are `bento msg`, bento Settings and scripts, talk to it through one socket that carries JSON.
Its path is in `$BENTO_SOCKET`, which bento sets for everything it starts, and it works without a Wayland connection.
The format belongs to bento and can change at any time: it isn't niri's IPC.

Each request is one line of JSON with its kind in `"type"`, and bento answers it with one line.
Keys are camelCase.
A `subscribe` request turns the connection into a stream of events, so a program that wants both opens two connections.

```sh
echo '{"type":"get","what":"windows"}' | bento msg raw-request
echo '{"type":"action","name":"focus-workspace","args":[3],"properties":{}}' | bento msg raw-request
```

Requests:

- `get` reads one of `version`, `monitors`, `workspaces`, `windows`, `groups`, `layers`, `focused`, `keyboardLayouts`, `overview`, `casts`, `microphoneUses`, `cameraUses`, `engine`, `engineState` and `actions`.
  Monitors, workspaces, windows and groups are bento's objects, with the same names layout engines see them by.
  `engine` is the running engine's name, actions with their arguments, settings and window rules.
  `engineState` is whatever the running engine exposes about itself, in a shape of its own.
  `actions` is bento's own actions with their arguments.
- `action` runs an action by name with its arguments and properties, as written in a bind, and parses it the way the config does, so the same things are invalid.
  Besides bento's actions it runs the running engine's, by their names.
  `window` and `workspace` aim it at another window or workspace than the focused one.
- `output` changes a monitor's configuration temporarily, `pickWindow` and `pickColor` let the user pick, `loadConfigFile` reloads the config, `focusWindow`, `focusWorkspace`, `setWindowUrgent` and `stopCast` do what they say.
- `subscribe` takes the kinds of events to get, or all of them.
  A new subscriber first gets the current state as events like `monitorAdded` and `windowAdded`.
  The events are `monitorAdded`, `monitorChanged`, `monitorRemoved`, the same for `workspace`, `window` and `group`, `focusChanged`, `engineChanged`, `engineStateChanged`, `keyboardLayoutsChanged`, `keyboardLayoutSwitched`, `overviewChanged`, `castsChanged`, `microphoneUsesChanged`, `cameraUsesChanged`, `configLoaded`, `screenshotCaptured`, `touchpadToggled`, and `brightnessChanged`, `keyboardBacklightChanged` and `volumeChanged`, which say what the brightness, keyboard backlight and volume actions changed, for a shell to show.

`bento msg` is the command line for all of it, with readable output and raw JSON with `-j`.
Its subcommands are named for the requests: `bento msg windows`, `bento msg engine-state`, `bento msg action focus-workspace 3`, `bento msg action -p focus=false move-window-to-workspace 2`, `bento msg subscribe windowAdded windowRemoved`.
`bento msg --help` lists them all.

## Layout engines

In bento, tiling is done by a layout engine: a script that runs the presentation of the whole session.
bento keeps the objects, monitors, workspaces, windows and groups, and each workspace has a camera over an unbounded canvas.
The engine decides everything else: where tiled windows go, which window has focus, where each camera points, what actions do, and what's drawn between the windows, like tab bars and hints.
bento runs one instance of it for the whole session, which sees every monitor, workspace and window, so crossing from one to another is just the engine's own logic.
Concepts like columns, cells or gravity belong to the engine, not to bento.

Pick an engine, or an engine file, in the `tiling` section:

```kdl
tiling {
    layout "niri"
}
```

```kdl
tiling {
    // A path, absolute or relative to the config file, with the file of its settings.
    layout "~/src/spiral.js" settings="~/.config/bento/engines/spiral.kdl"
}
```

Engines aren't interchangeable presets.
Each one defines how the workspace works, with actions of its own.
So each engine has a config file of its own for its settings, its window rules and your binds for its actions, loaded only while that engine runs.
A built-in engine's is `engines/<name>.kdl` next to the config, like `~/.config/bento/engines/bento.kdl`.
An engine file's is the one the config names next to it, like `engines/spiral.kdl` above, and none is read if it names none.
Picking an engine file in bento Settings asks where its settings come from: Start Fresh makes an empty file in `~/.config/bento/engines/`, and Use a Backup… takes one you have, wherever it is.

The file holds only what you change: an engine's defaults, for its settings, window rules and binds, stay in the engine, so a newer engine's defaults reach you, except what you changed.
Switching engines switches which file is loaded, so nothing breaks.

When the engine file changes, bento reloads it, just like the config.
Engines can keep their state across reloads, so your windows stay where they are while you work on an engine.

### Engine settings

Engines declare their own settings, set in `settings` in the engine's file:

```kdl
// ~/.config/bento/engines/bento.kdl
settings {
    gravity false
}
```

A setting is its name followed by its values, and the engine declares the type of each:

- a boolean, `true` or `false`;
- a number;
- a string;
- a choice, one of the strings the engine lists;
- a size, written like `"50%"` for a proportion of the working area or `"800"` for logical pixels;
- a color, written `"#rrggbb"` or `"#rrggbbaa"`, or `"#rgb"`;
- a gradient, written with properties instead of values, like niri's: `from` and `to` colors, and optionally an `angle` in degrees (0 goes up, 90 to the right, and 180, top to bottom, by default), `relative-to` (`"node"`, the default, or `"view"` for the whole view of the workspace) and `in`, the color space to mix in (`"srgb"`, `"srgb-linear"`, `"oklab"`, or `"oklch"` with `"shorter hue"`, `"longer hue"`, `"increasing hue"` or `"decreasing hue"`): `active-gradient from="#80c8ff" to="#c7ff7f" angle=45 relative-to="view" in="oklch shorter hue"`;
- a folder, written as its path with `~` for the home folder, like `"~/Projects"`, or as one of your standard folders by the name `~/.config/user-dirs.dirs` gives it, like `"$XDG_DOCUMENTS_DIR"`, which is that folder whatever it's called in your language;
- pins, apps pinned in order, some in named groups, which are always a list, written as children, `pinned { app "firefox"; group "Games" { app "steam"; app "heroic"; }; }`, and reach what declares them as `["firefox", { group: "Games", apps: ["steam", "heroic"] }]`;
- or a list of any of those but a gradient, written as several values: `preset-column-widths "33%" "50%" "67%"`.

A size written with no value, like `default-column-width` alone on its line, leaves it to the window.
So does a gradient: written alone, it takes the gradient away.
`bento validate` checks the settings against what the engine declares, and so does bento when it loads the config.
`bento msg engine` lists the running engine's settings with their types and current values, and its actions and window rules, and `bento msg -j engine` gives the same as JSON for tools like settings screens.
bento Settings shows the running engine's settings that name a page of it, like `page: "engine"`, with a field for each type; one that names none is the engine's to change where it shows.

Settings can differ per output and per named workspace, like the settings of `layout {}`.
An `output` or `workspace` block in the engine's file holds the settings that change there:

```kdl
// ~/.config/bento/engines/niri.kdl
settings {
    default-column-width "50%"
}

output "DP-2" {
    settings {
        default-column-width "33.333%"
    }
}

workspace "web" {
    settings {
        default-column-width "100%"
    }
}
```

A workspace has the settings of `settings {}`, then those of its output, then its own by name, and each replaces the one before it setting by setting.
Outputs are matched like they are in the main config, by connector, or by make, model and serial; workspaces by their name, ignoring case.
Engines read a workspace's settings from the workspace, and `bento.settings` stays the top-level ones.

What works under every engine is bento's and stays in the main config.
Engines get its values, such as `gaps` and `struts`, and decide what they mean.
Borders, focus rings and shadows look the way the `layout {}` section says, whatever the engine.
Anything that belongs to one way of tiling, like column widths, is a setting of the engine that has it.

### Window rules

Window rules split the same way.
Rules that make sense under every engine, like `open-floating`, `opacity` or `block-out-from`, are bento's, in the main config.
Rules that belong to an engine's way of working are declared by the engine, and written in its file with the same `match` and `exclude`, and properties written like settings:

```kdl
// ~/.config/bento/engines/niri.kdl
window-rule {
    match app-id="firefox"
    default-column-width "67%"
}
```

Where several rules match a window, later ones win, as in the main config.
`bento validate` reports properties the engine doesn't declare and values of the wrong type.

Floating windows are bento's, and so are the rules for them, in the main config: `default-floating-position` says where a window that opens floating goes, and `default-floating-size` the size it's asked to open at.
Each side is logical pixels, like `800`, or a share of the working area, borders and all, like `"50%"`, and a side left out is the window's own choice, as is a size the window doesn't take.
Where several rules set it, each side is the last one's that sets it.
Under an engine that keeps every window, like `windows11`, there's no floating layer, and the engine sizes windows itself.

```kdl
window-rule {
    match app-id="pavucontrol"
    open-floating true
    default-floating-size width=800 height="60%"
}
```

### Actions

Moving around and resizing tiled windows is the engine's: each engine has its own actions, named for what they do in it.
The `niri` engine has niri's, like `focus-column-left` or `consume-or-expel-window-left`, and the `bento` engine has its own, like `focus-left` or `stack-from-right`.
They come with keys of their own, and keys of yours go in the engine's file, by the action's name, followed by any arguments:

```kdl
// ~/.config/bento/engines/bento.kdl
binds {
    Mod+Shift+H { focus-left; }
    unbind { swap; }
}
```

The main config can't bind them, so its binds work whichever engine runs.
Everything else is bento's own and bound in the main config: spawning, screenshots, workspaces, monitors, the overview, and floating windows, which have their own actions like `focus-floating-left` and `move-floating-left`.

The hotkey overlay, on <kbd>Super</kbd><kbd>Shift</kbd><kbd>/</kbd>, lists the few actions that bento, the engine and the shell mark as important, while they're bound, and the programs you bind to <kbd>Super</kbd>.
A title on a bind adds it, or changes what it's called, and `hotkey-overlay-title=null` hides it:

```kdl
binds {
    Mod+M hotkey-overlay-title="Maximize the Window" { maximize-window-to-edges; }
    Mod+Shift+E hotkey-overlay-title=null { quit; }
}
```

Grouping is bento's too. A group is a set of windows that engines can address together, and which one is active, nothing more: it doesn't mean tabs, or one place in the layout, or that only one of its windows shows. How it looks is up to the engine, which can show tabs, a carousel or anything else.
`group-window-left`, `group-window-right`, `group-window-up` and `group-window-down` group the focused window with the nearest one in that direction, by where the engine put them, and `ungroup-window` takes it out.
Engines can group windows too, and read the groups, through `bento.groups` and `bento.createGroup`.
Floating windows can't be in a group, and a window that closes or floats leaves its group; a dragged window keeps its group, unless the engine takes it out.

Searching windows is bento's too. An engine starts a search over a group's windows, a workspace's, or every window with `bento.search`, and bento keeps the query, takes the typing, and matches it against the windows' titles and app ids: whole words first, then prefixes, then substrings, then letters in order, and not at all windows that don't match.
While it runs the keyboard goes to the search's field, a node that bento draws and the engine places and styles, and apps get no keys; binds that can't be inhibited still run.
Typing, Backspace, Delete, the arrow keys, Home, End, Shift for selecting, Ctrl+A, Ctrl+C, Ctrl+X and Ctrl+V work in it, and screen readers see it as a text input.
Enter picks the best match, which reaches the engine as an `activaterequest` for that window, and Escape cancels.
Text from an input method can't be typed into it yet.

Run an engine's action from the command line with `layout-action`, followed by the action's name and any arguments:

```sh
bento msg action layout-action focus-left
```

`bento validate` checks that the engine has the actions your binds name, and that their arguments fit.
`bento msg engine` lists every action the running engine has, with what it does and the arguments it takes.

Engines see every monitor and workspace, so their actions can go from one to another.
The `niri` engine has `focus-column-or-monitor-left` and `move-column-to-workspace-down`, and the `bento` engine has `focus-left-or-monitor` and `move-down-or-to-workspace`.
bento's own actions, like `focus-monitor-left` or `move-window-to-workspace-down`, do the same for one window, whatever the engine.

### Writing a layout engine

A layout engine is a single JavaScript module.
It exports `meta`, which describes the engine, and a default function that creates it, once for the whole session.
The engine learns what happens from events on bento's objects, the way the DOM works, and changes the objects with method calls:

```js
export const meta = {
    api: 2,
    name: "row",
    actions: {
        "swap-with-first": { description: "Swap the focused window with the first one." },
    },
    settings: {
        width: { type: "number", default: 0.5, description: "Window width, as a proportion." },
    },
};

export default function create(bento) {
    // The windows of each workspace in order, by workspace id.
    const rows = new Map();
    const rowOf = (ws) => {
        if (!rows.has(ws.id)) rows.set(ws.id, []);
        return rows.get(ws.id);
    };

    // Puts the windows of a workspace side by side.
    function layout(ws) {
        const gaps = ws.config.gaps;
        const area = ws.tilingArea;
        const w = ws.monitor.round(area.w * bento.settings.width - gaps);
        rowOf(ws).forEach((win, i) => {
            win.place({ x: area.x + gaps + i * (w + gaps), y: area.y + gaps, w, h: area.h - gaps * 2 });
        });
    }

    function onRemove(e) {
        const ws = e.target.workspace;
        const windows = rowOf(ws);
        windows.splice(windows.indexOf(e.target), 1);
        layout(ws);
        if (ws.focused === null || ws.focused === e.target) windows[0]?.focus();
    }

    bento.addEventListener("windowadd", (e) => {
        rowOf(e.window.workspace).push(e.window);
        e.window.addEventListener("remove", onRemove);
        if (e.activate) e.window.focus();
        layout(e.window.workspace);
    });

    bento.addEventListener("action", (e) => {
        if (e.name !== "swap-with-first" || e.window === null) return;
        const windows = rowOf(e.window.workspace);
        const i = windows.indexOf(e.window);
        [windows[0], windows[i]] = [windows[i], windows[0]];
        layout(e.window.workspace);
    });
}
```

`meta.actions` lists every action the engine has, with a description of what it does.
An action can't take the name of one of bento's own actions, like `spawn`: the engine fails to load if it does.
An action that takes arguments says which, in order, so that bento can check binds and fill in defaults, and settings screens can offer the right field:

```js
"resize": {
    description: "Grow the focused window towards a side.",
    args: [
        { name: "cells", type: "number", default: 1 },
        { name: "side", type: "choice", choices: ["left", "right"] },
    ],
},
```

An action's `bind` gives its default keys: a key, or a list of keys and of keys with the arguments they run it with, like `bind: ["Mod+R", { key: "Mod+Minus", args: ["-10%"] }]`.
With `important: true`, the hotkey overlay lists the action while it's bound, by the first sentence of its description. Mark only the few that someone new to the engine needs first; the others don't show there unless a bind gives them a title. A shell module's actions take it too.

Argument types are `boolean`, `number`, `string`, `choice` (one of `choices`), `size`, `workspace` and `monitor`.
A size is written like `"50%"`, `"+10%"` or `"800"` and reaches the engine as `{ op, value, unit }`.
A workspace is written as an index on the focused monitor, counting from 1, or a name, and a monitor as a connector name like `"DP-2"`; the engine gets the object, or `null` when there isn't one.
Arguments with a `default` can be left out, and an action without `args` takes none.

An engine can declare window rules too, in `meta.windowRules`, which are written in its file and reach the engine as each window's `rules`.
Settings and rules of type `size` reach it as `{ proportion }` or `{ fixed }`, those of type `color` as the `"#rrggbb"` string, and those of type `gradient` as `{ from, to, angle, relativeTo, in }` with what was written, or `null`.
A color or a gradient goes straight into a node's `background`, or the `color` of its `border`.
An engine reads its settings from `bento.settings`, or for a workspace from `workspace.settings`, which has what the engine's file sets for the workspace's output and for the workspace by name on top.

For a complete engine to start from, copy [`examples/template.js`](resources/layouts/examples/template.js): under 250 lines, comments included, that put one main window on the left and stack the others on the right, with a line drawn between them, comments on every event, what bento does when an engine leaves one out, and tests next to it.

The full API, with every event an engine can handle, is in [`bento-layout.d.ts`](resources/layouts/bento-layout.d.ts).
In short:

- **Objects** are what the engine reads and changes: monitors, their workspaces, windows, each workspace's camera, and groups. Properties are read-only, and every change is a method call that says whether it worked, like `win.place(rect)`, `win.focus()`, `win.moveTo(workspace)` or `workspace.camera.move({ x })`.
- **Events** tell the engine what happened, on the object they concern: `windowadd` on `bento`, `remove` or `moderequest` on a window, `change` on a monitor or workspace, swipes over a workspace, drags of a window, which stays the engine's and is placed by it as it goes, what an app drags, like a file, with `dndstart`, `dndmove` and `dndend` on `bento`, for scrolling the view under it, resizes and double clicks on a window's edges, and `action` when a bind runs one of the engine's actions.
- **Groups** are bento's own: a set of windows that engines can address together, and which one is active. Its windows stay ordinary windows. Any engine can use them, `bento.createGroup` makes one, and native group binds work under every engine. How a group looks is the engine's.
- **Search** is bento's own: `bento.search(scope)` starts it, and the engine gets a `Search` with the query, the matching windows best first, and the field to place in a tree, and hears `change` and `end`.
- **Nodes** are what the engine draws: boxes, text and images in a tree for each workspace, which also holds the windows. Tab bars, hints and drop targets are nodes. bento renders the tree and runs the transitions the engine describes, so no engine code runs per frame.
- **State** can be exposed with `bento.exposeState`, so that the shell, bento Settings and scripts can read it through bento's socket, and `unload` can keep state for the next instance of the engine when it reloads.
- **Timers and the keyboard**: `bento.setTimeout` calls back after a delay, between events, and ends with the engine. `bento.grabKeyboard()` takes the keyboard for a short interaction the person started, like picking a window by the letter it shows: keys come as `keydown` and `keyup` with their name, the text they type and the modifiers held, and apps get none until `releaseKeyboard()`, Escape (unless the engine prevents it), a click outside what the engine draws, the lock screen or keyboard focus moving elsewhere ends it, which `keyboardrelease` says. A `keydown` also says which of the engine's actions its key runs as a bind, so that what an action opened, like a window switcher, goes on with the same keys. Outside a grab, an engine only hears `modifierschange`.
- **Screen readers** hear what the engine draws through `bento.announce(text)`, like the window a switcher selects.
- **Its own settings** can be written with `bento.setSetting(name, value)`, for a choice the person makes in what the engine draws, like which windows its switcher lists. bento writes it in the top-level `settings {}` of the engine's file, and a value of `null` or the default takes it out; once the file is read again, the engine hears `configchange`, as after an edit by hand. A value that doesn't fit, or a file with an error, leaves the file as it is, and bento's log says why.
- **Queries** ask the engine without changing anything, like `newwindowsize`, what size a new window should start at.

bento animates everything an engine changes, so engines only say where things go.
bento runs engines for API version 2 only, `api: 2` in `meta`. Until bento's first release, the API changes without keeping old versions.

### Testing layout engines

Engines can be tested with [node](https://nodejs.org), without running bento.
`resources/layouts/test/host.js` plays bento's role: it opens and closes windows, runs actions, drags and resizes, types keys, lets time pass for timers, and shows where the engine puts everything.

```js
import { test } from "node:test";
import assert from "node:assert/strict";
import { TestHost } from "./host.js";

test("windows go side by side", async () => {
    // The path is relative to host.js.
    const host = await TestHost.load("../row.js");
    const a = host.open();
    const b = host.open();
    assert.deepEqual(host.rect(b), { x: 656, y: 16, w: 624, h: 688 });
    assert.equal(host.focused(), b);
});
```

```sh
node --test resources/layouts/
```

### Limits

Engines run in a sandbox, so an engine from someone else can't do anything but arrange windows.
They have no access to files, the network or other modules, and each call has a memory limit and a time limit.
The time limit is 250 ms of CPU time, so time a busy machine keeps bento waiting doesn't count.

When an engine fails, bento keeps going:

- If a call throws, bento keeps what the engine did before the error and logs it.
- If a call runs out of time, bento starts the engine over, from where the windows are.
- If the engine doesn't load, bento keeps the previous one, or falls back to a simple engine that puts windows side by side.

## The bento engine

The `bento` engine, the default, puts tiled windows on a grid of cells.
Like niri's strip of columns, the grid scrolls horizontally without end, and every workspace has its own grid, with cells that fit its monitor.
Unlike niri, a window doesn't have to fill a column from top to bottom.
Every window covers a rectangle of whole cells: a starting column and row, plus a span.
So windows can sit in different rows, stack on top of each other, and span several cells in either direction.

The grid has 12 rows by default.
The view is a multiple of 12 columns wide: bento picks the multiple that makes cells closest to square, from the output size, the gaps and the rows.
So halves, thirds, quarters and sixths of the view are whole numbers of cells across, and with 12 rows, down too.
Window sizes snap to whole cells.

The engine's `rows` setting, in `~/.config/bento/engines/bento.kdl` like `gravity` below, gives the grid more or fewer rows, from 1 to 48; past 12, a monitor only takes as many as fit at 16 px a row.
Fewer rows make moves and resizes take bigger steps, and more rows finer ones.
Windows keep their share of the height when it changes, and stacked windows still fill it; with fewer rows than windows in a stack, the ones that don't fit move beside it.
Going back to as many rows as before puts windows back as they were, unless they were resized in between.
With a row count that doesn't divide evenly, like 9, sizes given as proportions round to whole cells.

Its actions are named for what they do on the grid, and `bento msg engine` lists them all with what each does.
`focus-left`, `focus-right`, `focus-up` and `focus-down` go to the nearest window that way, even diagonally, and `move-left` and the rest move the focused window one cell, swapping with a window in the way.
In a group, `focus-left` and `focus-right` first go through its windows, and `move-left` and `move-right` reorder them.
A window's stack is the windows covering the same column of cells: `stack-from-right` stacks the window on the right under the focused one and `unstack` takes the focused one out, `focus-stack-top` and `focus-in-stack N` move within it, and stacking never groups windows.
`set-width`, `set-height`, `cycle-width` and `cycle-height` size the focused window in whole cells.
Actions like `focus-index N` count the places where windows start, from left to right starting at 1.

By default, windows slide left within their rows until they touch another window, and the grid has a fixed left edge.
You can turn this off with the engine's `gravity` setting, in `~/.config/bento/engines/bento.kdl`:

```kdl
settings {
    gravity false
}
```

Without gravity, windows stay where you put them, and only columns of cells that are completely empty between windows collapse.
The grid also has no left edge then, so windows can be pushed or moved further left than the first one.

The engine's other settings are in its file too, written at their defaults.
`center-focused-window` and `always-center-single-window` say when the view centers the focused window, `default-width` is the width new windows open with, and `preset-widths` and `preset-heights` are what `cycle-width` and `cycle-height` go through.
`hint-color` is the color of the hints.
Its window rules set `default-width`, `default-height` and `open-full-width`.

`group` groups windows, as a bento group: while you hold the keys of its bind, each press picks the focused window, or unpicks it, and letting go of them groups the picked windows where the first one is.
Picking one window of a group alone takes it out, and picking windows of other groups moves them.
A group shares its area as a carousel: the active window takes most of it, and the others show as slits of their middle beside it, in order, half of the gaps apart.
Every window of a group is as large as the active one, so that activating one only moves it.
An area is always wide enough for the smallest width its windows accept, with a group's slits beside it, and pushes the windows after it out of the way.
Pointing at a slit widens it, and clicking it activates its window.
A group made by bento's own group actions shows as a carousel in the area of its active window, and while a group is fullscreen or maximized, only its active window shows.
Dragging a window shows the targets around the pointer: a round dot inside each edge of a window, which splits it and gives the dragged window the half on that side, a pill on each edge two windows share, which stuffs the dragged window between them, and a pill between two windows of a group, which it joins there.
Targets sit on the windows rather than in the gaps, so they work without gaps too.
Away from them, it shows the cells the window would land on.
Double-clicking the left or right edge of a window toggles its full width, and the top or bottom edge its full height.
Swiping sideways scrolls the view, and snaps it to window edges when the fingers lift.

It also has actions for two windows at a time:

- `split-h` splits a window's cells in two side by side, and gives one half to another window.
- `split-v` does the same with stacked halves.
- `swap` swaps two windows' places and sizes.

Each takes two presses.
The first press picks the focused window and highlights it with a node the engine draws.
Then focus another window as usual, and press again.
Pressing again on the window you picked first cancels.

`stuff` puts the focused window between two windows that touch, side by side or stacked, or between two windows of a group, which it joins.
The first press highlights the window and shows a pill on each place it can go, the one nearest to it picked.
`focus-left`, `focus-right`, `focus-up` and `focus-down` pick the next place in that direction, and any other action cancels.
The second press puts the window there.

Where the grid ends, actions go on to the monitor or workspace beside it:

- `focus-left-or-monitor` and `focus-right-or-monitor` focus the monitor to the left or right, and `focus-up-or-workspace` and `focus-down-or-workspace` the workspace above or below, when there is no window that way.
- `move-left-or-to-monitor` moves a window to the monitor to the left once it can't move left, and `move-up-or-to-workspace` and `move-down-or-to-workspace` to the workspace above or below once it can't move up or down. The grid has no end to the right, so there is no such action for that side.
- `move-to-workspace N` and `move-to-monitor "DP-2"` move the focused window, with its group, to a workspace of the focused monitor or the active workspace of a monitor.

Focus goes along with what moves.
bento's own `move-window-to-workspace` actions move one window and leave its group.

Alt+Tab is the engine's too, with the same window switcher, actions and settings as [the niri engine](#the-niri-engine).
The moves are on `Mod+Ctrl+Shift` by default, which bento's own binds leave free.

## The niri engine

The `niri` engine is niri's scrollable tiling as a bento layout engine, ported from niri's `src/layout/scrolling.rs` to JavaScript in [`resources/layouts/niri.js`](resources/layouts/niri.js).
Its functions keep niri's names where they do the same thing, so the two are easy to compare.

niri's layout actions, bound in `engines/niri.kdl`, the column settings in its `settings {}`, window rules that size and place new windows, and tabbed columns all work like in niri.
It differs in these ways:

- **Its settings are in its file.**
  `engines/niri.kdl` has `settings {}` for `center-focused-column`, `always-center-single-column`, `default-column-width`, `preset-column-widths`, `preset-window-heights`, `default-column-display`, `tab-indicator` and its `tab-indicator-position`, `-width`, `-gap`, `-gaps-between-tabs`, `-length`, `-corner-radius`, `-place-within-column`, `-hide-when-single-tab`, the colors `-active-color`, `-inactive-color` and `-urgent-color`, and the gradients `-active-gradient`, `-inactive-gradient` and `-urgent-gradient`, and `insert-hint` with the color `insert-hint-color` and the gradient `insert-hint-gradient`.
  A gradient wins over the color next to it, as in niri, and none is set by default.
  A gradient's `relative-to` is `"node"`, the tab or the hint, or `"view"`, where niri says `"window"` or `"workspace-view"`.
  Its window rules set `default-column-width`, `default-window-height`, `default-column-display` and `open-maximized`, and the colors and gradients of the window's tab, as niri's `tab-indicator` rule does: `tab-indicator-active-color`, `-inactive-color`, `-urgent-color`, `tab-indicator-active-gradient`, `-inactive-gradient` and `-urgent-gradient`.
  A window's rule comes before the settings, and in each a gradient before the color.
- **Its settings can differ per output and workspace.**
  Like niri's `layout {}` in an `output` or a `workspace`, the file's `output "DP-2" { settings { … } }` and `workspace "web" { settings { … } }` set the settings for one output or named workspace, see [Engine settings](#engine-settings).
  Every setting of the engine can differ there, and each workspace has its own strip, so they apply where the workspace is.
- **Animations are bento's.**
  bento animates the windows and the view the same way for every engine, with the `window-movement` and `horizontal-view-movement` animations, so they can look slightly different from niri's own.
- **Actions that cross an edge take the whole column.**
  `focus-column-or-monitor-left`, `focus-window-or-workspace-down`, `move-column-to-workspace`, `move-column-to-monitor-left` and the rest of niri's go on to the monitor or workspace beside, and a trailing `false`, like `move-column-to-workspace 2 false`, keeps the focus where it is, as niri's `focus=false` does.
  The moves to another workspace are on `Mod+Ctrl+Shift` by default: bento's own binds for moving one window use the chords niri uses for them.
- **Tabbed columns are groups.**
  A tabbed column's windows are one bento group, so a group made by bento's own group actions shows as a tabbed column, and the tab indicator and the insert hint are drawn by the engine, following the `tab-indicator-*` and `insert-hint*` settings.
  Stacked columns stay the engine's own.
- **Gestures and edges.**
  Swiping sideways scrolls the view and snaps to a column with the swipe's speed, and double-clicking the left or right edge of a window toggles its column's full width, and the top or bottom edge the window's full height.
- **Alt+Tab is the engine's.**
  Its window switcher, `switch-windows` on Alt+Tab and Mod+Tab and `switch-app-windows` on the key above Tab, each with Shift going back, works like niri's, and its `switcher-open-delay` and `switcher-preview-height` are on Multitasking in bento Settings, with `scroll-when-dragging`, which scrolls the view while an app drags something near its edge.
  Its header shows which windows it can list, every one, the workspace's or the monitor's, as buttons with their keys, A, W and M, the one listed highlighted, and the Save preference switch, which P turns on or off: while it's on, the switcher opens on what it listed last, kept as `switcher-saved-scope` with `switcher-save-preference` in the engine's file, rather than on what its bind says.
- **Switching engines starts from where the windows are.**
  The engine keeps its columns when bento reloads it, but when you switch to it from another engine, it builds columns from the windows' positions.
- **Its state is readable.**
  The engine exposes its columns for each workspace, with their windows, widths, display and active window, for the shell and scripts to read through bento's socket.

Everything outside the tiled windows, like workspaces, monitors, floating windows and the overview, is bento's, the same as with every engine.

## The windows11 engine

The `windows11` engine manages windows the way Windows 11 does, in behaviour only.
Windows overlap and stay where you put them: each opens at the size it asks for, centred, a step down and to the right of a window already there, and dialogs open centred over their parent.
Focusing a window raises it, and focus never follows the pointer: a window takes focus when you click it.
Every window is the engine's, so bento's floating layer is off under it, and windows move with the pointer from the first pixel without the view ever scrolling.

- **Snapping.**
  Dragging a window to the left or right edge of the screen snaps it to that half, to a corner to that quarter, and to the top edge maximizes it, with a preview of where it will go.
  Dragging it away gives it its own size back.
  `Mod+Left` and `Mod+Right` snap to a half, and toward the other side give the window its own size back; `Mod+Up` and `Mod+Down` go between halves, quarters, maximized and minimized.
- **Snap Assist.**
  After a window snaps, the other windows show as thumbnails in the space left, to pick one to fill it, with the pointer or with the arrows and Enter.
  `Mod+Z` shows the snap layouts (halves, two thirds and a third, three columns, quarters) to snap the focused window into a zone, and then fills the other zones the same way.
- **Shared edges.**
  Windows snapped side by side resize together: dragging the edge between them moves it for all of them.
- **Tabs.**
  Dropping a window just above another, or on a group's tab strip, groups them as tabs, with the strip above the active window.
  A tab lights up under the pointer, shows a live preview of its window after a second, and has a close button for its window; dragging a tab pulls it out, and dragging the strip moves the whole group.
  The strip's buttons follow the title bar button layout of the desktop settings, and its close button ungroups the windows without closing them.
- **Switching and minimizing.**
  `Alt+Tab` shows the workspace's windows, minimized ones included, most recently used first, and letting go of Alt picks one.
  Apps' minimize buttons and taskbars minimize windows, and so does `Mod+Down`; `Mod+Comma` minimizes every window on the workspace, or brings them back.
  GTK apps show a minimize button only under an engine that minimizes, like this one, and only with it turned on in bento Settings, under Windows, Title Bar Buttons.
- **Options.**
  `snap-assist` and `edge-snap` in `engines/windows11.kdl` turn Snap Assist and snapping by dragging off.

The switcher's thumbnails are live copies of the windows, which stay where they are behind it, and it shows the workspace's own windows, like Windows does by default.
Snap Assist's thumbnails are the windows themselves, so the one you pick grows from its thumbnail into its place.

## Status

bento does not guarantee stability, but does most things expected of a Wayland compositor.

## Contributing

Not accepting contributions until 2027

## License

bento is licensed under GPL-3.0-or-later, the same as niri. See [LICENSE](LICENSE).

## Contact

@faetalize on Discord.

Join the discord server: https://discord.gg/EZFTEvWWxC
