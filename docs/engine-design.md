# Engines, objects and actions

How layout engines and bento split the work: the design as agreed, written as the starting point
for building bento and its engines from scratch. It describes what they do, not how far along the
code is; whatever the code does differently is a gap to close.

## Terms

- **bento**: the compositor, a fork of niri.
- **niri**: the upstream compositor, where bento's native actions come from.
- **Engine**: a `*.js` layout engine, like `bento.js`, `niri.js` or a user's own file.

## Decisions

### Engines run the presentation

Engines control window placement, layout, focus and the camera. bento doesn't take over after an
engine's action: there are no fallbacks. What an action does is all in the engine's code.

bento keeps:

- defining the objects: monitors appearing and leaving, their geometry and scale, windows'
  surfaces and size limits;
- the workspace structure and floating, below;
- panels and other layer-shell surfaces, the lock screen and popups;
- drawing: animations, borders, focus rings and shadows, and fullscreen windows above panels;
- the mechanics of input and pointer grabs, while the engine decides what a move or resize
  does.

### Primitives are objects

bento defines the objects, and engines address them:

- **Monitor**
- **Workspace**
- **Window**
- **Camera**
- possibly a few more.

A primitive is the definition of one of these objects, not an action helper like
`focusMonitor`.

Engines read objects through properties, which are read-only. Every change is a method call,
which can take options like `{ animate: false }` and returns whether it worked:

```js
win.place({ x: 0, y: 0, w: 800, h: 600 });          // false if the window refuses the size
workspace.camera.move({ x: 1200 }, { animate: false });
```

A change in a compositor is never just setting a value: it animates, tells the app, and can be
refused. A method call makes that visible, where a setter would hide it.

Some changes are carried out by bento after the engine's call returns, like moving a window or a
workspace, showing or renaming a workspace, or changing a group. Their methods return whether the
request is valid as the engine sees it. If bento then refuses one, for example because the target
workspace went away, the engine gets the event that undoes it, like the window's `move` back, so
its own state stays right.

Windows answer the sizes they're placed at, and can take another, often by keeping their old
size, without ever having said they would. Engines hear each answer: once a window has answered
its placement, `win.settled` is true and `win.size` is the size it took, even when it didn't
change, and `change` fires when it settles. Engines can tell a window that refused a size from
one that hasn't answered yet, and make room for it.

The objects, as an engine sees them:

```js
class Bento {                    // what create(bento) receives
    get monitors() {}            // Monitor[]
    get focused() {}             // the focused Window, or null
    get config() {}              // bento's native settings: gaps, borders...
    get settings() {}            // this engine's settings, from its .kdl file

    window(id) {}                // find a Window by id
    setTimeout(callback, ms) {}  // call back later, see "Engines can wait"
    log(...args) {}
}

class Monitor {
    get name() {}                // "DP-2"
    get size() {}                // { w, h }
    get scale() {}
    get workingArea() {}         // minus panels
    get workspaces() {}          // its vertical stack, top to bottom
    get activeWorkspace() {}
    get left() {}                // neighbouring Monitor, or null
    get right() {}
    get up() {}
    get down() {}

    round(value) {}              // snap to physical pixels on this monitor
}

class Workspace {
    get id() {}
    get name() {}
    get monitor() {}
    get windows() {}             // Window[], bottom to top
    get camera() {}              // Camera
    get active() {}              // shown on its monitor?

    show() {}                    // switch its monitor to it
    moveTo(monitor, index) {}    // move it to another monitor, or within its stack
    rename(name) {}
}

class Window {
    get id() {}
    get appId() {}
    get title() {}
    get workspace() {}
    get rect() {}                // where the engine last placed it
    get size() {}                // the size it actually took
    get settled() {}             // whether it has answered its placement's size
    get minSize() {}
    get maxSize() {}
    get borders() {}
    get mode() {}                // "normal" | "fullscreen" | "maximized"
    get visible() {}
    get urgent() {}
    get data() {}                // anything the engine stored on it

    place(rect, { animate }) {}
    beginMove() {}               // start moving it with the pointer, like a title bar drag
    beginResize(edges) {}        // start resizing it with the pointer
    focus() {}
    raise() {}
    moveTo(workspace) {}
    setMode(mode) {}
    setVisible(visible) {}
    setData(data) {}
}

class Camera {
    get x() {}
    get y() {}
    get zoom() {}                // 1 shows the canvas at its size, 0.5 twice as much of it

    move({ x, y, zoom }, { animate }) {}
}
```

There's no `setActiveInColumn`: it only served niri's `is-active-in-column` window rule, which
belongs to `niri.js`.

### Engines subscribe to events

Engines learn about changes by listening for events on the objects they concern, the way the
DOM works:

```js
export default function create(bento) {
    bento.addEventListener("windowadd", (e) => { ... });
    monitor.addEventListener("remove", (e) => { ... });
}
```

An engine only listens to what it uses.

### One engine for the whole session

The config names one engine, and bento runs one instance of it for the whole session. That
instance sees every monitor, workspace and window, and keeps its state for all of them, for
example a grid per workspace. Crossing from one monitor or workspace to another is just the
engine's own logic, with no handing over between copies.

### bento owns the workspace structure

Workspaces are arranged as in niri: each monitor has a vertical stack of them, and bento decides
which workspace is above or below, and when an empty workspace appears or goes away. bento also
shows them: switching between workspaces, its animation, and the overview.

Engines still address workspaces as objects. They can switch to one, move one to another
monitor or within its stack, rename one, and move windows onto one. Because one engine instance
sees every workspace, moving a window between workspaces is just the engine changing where the
window is, with no handing over.

### The current monitor is apart from the focus

There are two: the window with the keyboard, and the current monitor, which actions on workspaces
and the shell's actions are about and where new windows open. A monitor always shows a workspace,
so a focused workspace isn't a third. The current monitor is the one the pointer last came onto or
was used on, or the one that last got the focus, whichever was later. The pointer never takes the
keyboard from a window by that. It's not a setting. Whether windows get focus from the pointer is
the engine's, and engines' actions go by the focus.

### bento owns floating

Floating is the exception to tiling: a place for popups, dialogs and anything short-lived that
shouldn't disturb the layout. bento handles it the same way in every engine: where floating
windows go and how they move. So it works the same everywhere, and doesn't depend on the engine
getting dialogs right.

Moving through floating windows with the keyboard is bento's too: bento has its own actions to
focus, move and resize floating windows, like `focus-floating-left` and `move-floating-left`,
which work under every engine and are bound on their own keys. Engine actions only act on what
the engine places, and no action checks which layer has focus to decide where it goes.

An engine can turn the floating layer off. An engine that is itself about free placement, like
a desktop-style `windows11.js`, places every window itself, and a second floating layer under
it would only confuse people about which layer a window is in.

A window asks to float when it's a dialog, when an `open-floating` window rule matches it, or
when `toggle-window-floating` runs on it. With floating off, these requests go to the engine,
with the reason (a dialog and its parent, the size it asked for, a rule, the action). Most of
the time the engine does nothing with them. The binds and rules stay valid under every engine.

### Engines own fullscreen and maximize

A window asking to go fullscreen or maximized, or an action like `fullscreen-window`, is a
request to the engine (`modeRequested`). The engine tells the window its mode and places it
however its paradigm wants: `niri.js` keeps a fullscreen window as a column in the strip that
can be scrolled away from, and `bento.js` keeps its cells so it goes back to its place. bento
draws a fullscreen window above panels.

### Engines that minimize say so

Minimizing is the engine's too, but only an engine that has somewhere for minimized windows to
go declares it, like a desktop-style `windows11.js`. Under one that does, apps are told they can
ask to minimize, so GTK shows its minimize button, and an app's or a taskbar's asking reaches the
engine as `minimizerequest`. Under one that doesn't, apps are told they can't, and no minimize
button shows.

### bento's native config works under every engine

bento only ships what makes sense under every engine: spawning, screenshots, workspaces,
monitors, floating, gaps, borders and the like. Native binds and settings never fail validation
because of the engine. If something only works with some engines, it doesn't belong in bento.

Everything that belongs to a paradigm comes from the engine that declares it. niri's column
actions (`focus-column-left`, `move-column-left`, `consume-or-expel-window-left`...) and the
column parts of `layout {}` (`preset-column-widths`, `default-column-width`,
`center-focused-column`...) become `niri.js`'s own actions and settings. `bento validate`
complains only when the config uses something the running engine doesn't declare.

### Engines declare every action they have

`meta.actions` lists all of an engine's actions, and bento only sends an engine the actions it
declared. No action names are shared between engines: `niri.js` declares niri's column actions,
and `bento.js` declares names that say what it does.

Each declaration has a description and the action's arguments, with their names, types,
defaults and allowed choices, so bento Settings can offer the right field for each one:

```js
actions: {
    "resize": {
        description: "Grow the focused window towards a side.",
        args: [
            { name: "cells", type: "number", default: 1 },
            { name: "side", type: "choice", choices: ["left", "right", "up", "down"] },
        ],
    },
}
```

In an engine's `.kdl` file, its actions are written like native ones, by bare name:
`Mod+R { resize 2 "right"; }`. An engine action named like a native action is an error when the
engine loads.

### Engines declare their own window rules

Window rules split like binds. Rules that make sense under every engine, like `open-floating`,
`opacity` or `block-out-from`, are bento's. Rules that belong to a paradigm, like
`default-column-width` or `is-active-in-column`, are declared by the engine, written in its
`.kdl` file and checked by `bento validate`, the same as its actions and settings. An engine's
default window rules are declared in the engine, like its settings' defaults, not written into
the user's file.

### Engines own horizontal swipes

A horizontal swipe goes fully to the engine: bento only reports how the fingers move, and the
engine moves the camera, or does anything else, with it. Vertical swipes switch workspaces,
which is bento's.

### Engines are told when monitors change

Engines learn when a monitor appears, goes away, or changes its size, scale or working area.
What an engine does about it is up to the engine.

### Engines draw their own surfaces

Hints aren't a bento concept: some engines won't have them. Instead, engines can draw anything
they want: create surfaces anywhere, animate and morph them, make them interactive, and set
their depth. Hints, tab bars, carousels, thumbnails and drop targets are all things an engine
draws with this.

It works like a browser: the engine describes its surfaces as a tree it keeps changing, and
bento renders them. bento also runs their animations, from transitions the engine describes
(like CSS transitions), so no engine code runs per frame and a slow engine can't make the
desktop stutter.

Windows are nodes in the same tree as the surfaces an engine draws. Depth, transforms, clipping,
morphing and transitions work the same for a window as for anything else the engine draws, so a
carousel of windows is just the engine moving window nodes.

Each workspace has its own tree. Workspaces and monitors aren't nodes: bento composes the
workspaces itself, since switching between them and the overview are bento's, and an engine
transforming a workspace would fight bento's animations.

bento draws the tree with its own renderer, on smithay's, and borrows little else from a
browser. Nodes come in a few kinds: boxes (a fill, a border and a corner radius, where fills and
borders are colours or gradients), text, images, windows, and copies of windows. A copy draws a
window's live contents again, fitted into the node, while the window stays where it is, like a
thumbnail in a window switcher; it can show a window from any workspace, on any monitor, and
takes the pointer as the engine's. Any node can have a transform,
opacity, clipping and transitions. Pointer events hit the topmost node under the pointer and
bubble up to its parents, like the DOM's. There's no layout system, since engines do their own
layout, and no browser engine underneath.

Engines only ever draw inside workspaces. Anything above them on a monitor, like a panel, an OSD
or a mini-map of an engine's columns, is the shell's job, and the shell can read the engine's
state to draw it.

bento draws everything engines show, and the shell provides nothing inside workspaces. Only bento
can draw windows, and everything an engine shows composes with them, so it all comes from one
place. Engines never get a raw text field: where typing is needed, like searching, it's a bento
function with its own text handling, and the engine only presents it.

### Engines decide where input on a window goes

A window can be drawn anywhere and at any size, so the engine says, for each window's node, where
pointer input on it goes:

- to the app, where the window is drawn: a window shown at a third of its size in an overview
  still takes clicks where they land on it;
- to the engine, as the node's own pointer events, with the app getting nothing: a thumbnail or a
  slit of a window that the engine expands or activates when it's clicked;
- nowhere, so that what's below it gets it: a window shown as a preview over others.

### Engines can move, resize and decorate windows with the pointer

Moving and resizing a window with the pointer are bento's mechanics, and the engine decides what
they do. Besides bento's own ways to start them, like dragging with the modifier held, an engine
can start them itself, like when the title bar it draws is dragged.

A window dragged with the pointer stays the engine's the whole time: it doesn't leave the
engine while it's carried and come back where it's dropped. bento runs the drag itself, grabbing
the pointer, showing the cursor and following it across monitors, and tells the engine:

- that a drag of one of its windows began, and where on the window the pointer holds it;
- each move, with the pointer and the workspace under it;
- its end, dropped where the pointer is or cancelled.

bento doesn't move the window meanwhile: the engine places it on every move, under the pointer
or wherever it likes, and draws it as it likes, smaller over a place it would join or faded over
one it wouldn't. The window keeps its group, its state and its place in the engine's order, and
the engine moves it to another workspace or monitor when the pointer goes there, since one engine
sees every workspace. A tiling engine that takes a window out of its layout while it's carried
does so itself, and so does one that scrolls its view near an edge during a drag: the camera is
the engine's.

An engine whose windows move freely, like `windows11.js`, says so, and bento then starts its
drags the way it starts floating windows': from the first pixel, and by the title bar in any
direction.

What an app drags, like a file or text, bento carries with the pointer and drops for the app,
and tells the engine where the pointer is, once a frame, like a window's drag. Scrolling the view
while it's held near an edge is the engine's, since the camera is. Switching workspaces at the
top and bottom edges of the overview is bento's, like the overview.

An engine can turn off, per window, the border, focus ring and shadow that bento draws around
it, to draw its own decorations instead. An engine that draws title bars sees which buttons the
desktop's settings put on each side, like GNOME's button layout, and hears when they change. It
can ask a window's app to close it, as bento's close action does, like from a close button it
draws.

### Engines decide whether focus follows the pointer

Whether a window gets focus when the pointer comes onto it is part of an engine's paradigm, so
it's the engine's to say, not bento's config: `niri.js` and `bento.js` have it as a setting, and
`windows11.js` never has it. bento does the focusing as the engine asks, for the engine's
windows, floating ones and panels that take the keyboard on demand, and the engine can limit it
to windows that focusing doesn't scroll the view to.

### Engines can zoom the camera

A workspace's camera can zoom as well as move, so the engine can show more or less of the canvas
than fits the monitor, like zooming out to see a whole strip of columns. Pointer input on a zoomed
workspace lands where things are drawn, the same as on a window drawn with a transform.

### Engines can wait

Engines can ask to be called back after a delay, like for focusing a window the pointer rests on,
or arranging windows once a burst of them has opened. The callback comes like an event, between
other events, never during one.

### Engines can take the keyboard briefly

An engine can take the keyboard for a short interaction, like picking a window by pressing the
letter it shows on it, or a mode where some keys resize the focused window until Escape. While it
holds the keyboard, it gets each key: its name, the text it types and the modifiers held. Apps
get no keys meanwhile.

The keyboard is only the engine's while it visibly holds it, for an interaction that the person
started: an engine can only take it while handling an action, a key, or a press on what it draws.
Escape always ends it unless the engine handles Escape itself, and so do a click outside what the
engine draws, the lock screen, and the engine failing. bento's binds that can't be inhibited keep
working throughout.

The keyboard has one owner at a time. A search has the keys while it runs, so starting one ends
the engine's hold on the keyboard, and the engine can't take it during one.

A key the engine holds says which of the engine's own actions its bind would run, so that what an
action opened goes on with the keys bound to it, whatever they are, like Alt+Tab pressed again in
a switcher.

Outside of that, engines are only told when the held modifiers change, like for showing hints
while Super is held. They never see keys they don't hold.

### Engines own window switching

Switching between windows, like with Alt+Tab, goes fully to the engine, which draws its own
switcher with copies of windows. bento has none. A switcher lists the windows the engine places:
floating windows are bento's, reached with its floating actions. bento keeps when each window was
last used, the order switchers and bento's `focus-window-previous` go by, so they agree.

What engines draw is pictures, so an engine has a screen reader say what a person needs to hear of
it, like the window a switcher selects.

### Grouping is bento's, its presentation is the engine's

bento has a native concept of a group of windows, which any engine can use. It's called
grouping rather than tabbing, because how a group looks is entirely up to the engine: tabs, a
carousel, thumbnails, or anything else.

A group is a set of windows that engines can address together, and which one of them is active.
Nothing more. It doesn't mean tabs, a single place in the layout, or that only one of its windows
shows at a time. Its windows stay ordinary windows, which the engine places, sizes, shows and hides
like any other, and order, looks and layout are the engine's.

Which windows are grouped is bento's state, not the engine's. Engines can call on bento to
change it, like `bento.createGroup([a, b])`, `group.add(win)`, `group.remove(win)` and
`group.activate(win)`, and native group binds work under every engine. An engine reads the
groups from bento and knows how to deal with them, but doesn't keep track of them itself.

### Search is bento's, its presentation is the engine's

bento can search windows, like groups, as a function any engine calls on. An engine starts a
search over a group's windows, a workspace's, or every window, and bento owns the rest of what
searching is: the query, typing with input methods and screen readers, and matching it against
windows' titles and app ids. The engine is told whenever the query or the matching windows
change, best match first, and decides how all of it looks: where the field sits and how it's
drawn, and what results look like, like dimming tabs that don't match.

Enter picks the best match, which reaches the engine as a request to activate that window, and
Escape cancels, as does a click anywhere but on the field, which then does what it normally does.
Either way, the engine is told the search ended.

### An engine's state is readable from outside

The state an engine keeps, like `niri.js`'s columns, is accessible to the rest of the desktop:
the shell, bento Settings and scripts can read it directly. Nothing has to translate an engine's
concepts into bento's for them to be seen.

Engine state isn't declared. Unlike a setting, which always maps to a control whatever it
means, state only makes sense to code that knows the engine, and that code learns its shape
from the objects themselves. Engines expose their state as they like.

### bento should be a desktop with its own shell

bento should ship its own shell (panel, launcher, notifications, on-screen indicators) next to
bento Settings, rather than relying on third-party shells built for niri.

bento should draw the shell itself, in the same frame as the windows, so that the shell's motion,
its glass and its content never get out of step. `shell-design.md` says how the shell should work.

Background effects, like blur and glass, should be bento's, and the same behind the shell as behind
apps, since only bento can see what's behind a surface.

### A private socket for state and actions

bento's own programs (bento Settings, the CLI and scripts) talk to bento through one socket,
carrying JSON: bento's objects, engine state as the engine exposes it, events, and actions. JSON
fits engine state, which isn't declared. Any toolkit or language can use it without bindings, it
can be inspected with `bento msg -j`, and it works without a Wayland connection.

The socket's format belongs to bento and its own programs, and can change at any time.
Compatibility with niri's IPC isn't a goal, and bento has no niri IPC socket: shells written for
niri, like noctalia, lose what they read from it. Third-party shells get the basics through
standard Wayland protocols (`ext-workspace`, foreign-toplevel, output management).

Wayland protocols are only for things tied to a surface, like background effects, since only
Wayland knows which window is which.

### A failing engine falls back

An engine that fails to load, throws while it starts, or runs out of time or memory three calls in
a row is replaced by the fallback engine, which places windows side by side and has no actions,
until its file changes. A call's time should be what bento's thread spends running it, so that a
machine busy with something else doesn't count against the engine. When a new version of a running
engine fails to load, the running one stays. The error shows in `bento validate`,
`bento msg engine` and bento Settings.

### Only the current API runs

bento runs engines for the current API version only. An engine for another version fails to
load, and says which version bento runs. Until bento's first release, the API changes without
keeping old versions or migrating old engines.

### Moving from niri is a one-off conversion

bento keeps no niri spellings natively and no aliases for them. Instead, a converter turns a
niri `config.kdl` into a bento config. bento Settings gets a "Migrate from niri" step that sets
the engine to `niri.js`, asks for the user's `config.kdl`, and sets everything up from it.

### Each engine has its own config file

The main config holds bento's native settings. Each engine's settings and the user's own binds
for its actions live in a `.kdl` file of their own, and bento loads the one for the running
engine. Switching engines switches which file is loaded, so nothing breaks, while validation
stays strict against the running engine.

An engine's settings are booleans, numbers, strings, choices, sizes, colours or gradients, as the
engine declares, and all but gradients can be lists. Engines and shells declare settings and
actions the same way, in `meta.settings` and `meta.actions`, and a setting shows in bento
Settings only on the page it names, as a shell's does. They can differ per monitor and per named
workspace, like bento's own `layout {}` settings: the engine's file can set them for an `output`
or a `workspace`, and the engine reads each workspace's settings from the workspace.

The main config picks the engine with `tiling { layout "…" }`. A built-in engine's file is
`~/.config/bento/engines/<name>.kdl`, by its name, so nothing records it. A custom engine, from a
file, is a step out of bento's defaults, and its file comes with that choice: the config names it
next to the engine, `tiling { layout "~/layouts/mine.js" settings="~/.config/bento/engines/mine.kdl" }`.
The engine's file holds its `settings {}`, its window rules and its `binds {}`; it's the user's,
and an engine's author never writes to it. The running engine can write its own settings there,
for a choice the person makes in what it draws, like which windows its switcher lists, as a
shell module writes its own: bento writes them into the file's top-level `settings {}`, checked
against what the engine declares, and reads the file again as after an edit by hand.

Config files never use `layout-action`: the engine's file names its actions directly, and the
main config can't bind them at all. `layout-action "name" args...` is only for running an action
of the running engine from the command line, `bento msg action layout-action ...`.

An engine's defaults, for its settings, its window rules and its binds, stay in the engine and
are read from it each time it runs, so a newer engine's defaults reach the user except for what
the user changed. Nothing is copied: the user's file holds only the user's changes, and a
built-in engine's file is made with the user's first change.

Switching to a custom engine in bento Settings picks its `.js`, then asks where its settings come
from. "Start Fresh" makes an empty file in `~/.config/bento/engines/`, named after the engine's
file, with a number if that name is taken; "Use a Backup…" picks a `.kdl` the user has. Settings
writes the engine and its file into the config together, and cancelling leaves the engine as it
was. The Engine page then shows the engine's file and its settings file, each of which can be
picked again. If a custom engine's settings file is missing, the engine runs on its defaults and
the Engine page says so.

### Binds: defaults stay with whoever declares them

An action is what a bind runs: one of bento's, the running engine's or a shell module's, with its
name, its arguments and options, and what it does, like `spawn "alacritty"`, `focus-workspace 1`
or `quit skip-confirmation=true`. The same name with other arguments is another action.

A bind is a chord that runs an action, with the bind's own settings: `repeat`, `cooldown-ms`,
`allow-when-locked`, `allow-inhibiting` and `hotkey-overlay-title`. A chord is a key, a mouse
button or a scroll, with its modifiers.

bento's binds are a set in which each chord runs at most one action, while an action has any
number of chords, or none: `F1` and `F2` can both run `spawn "alacritty"`, each with settings of
its own, but one chord can't run two actions. So the chord tells a bind apart, and the set has no
duplicates: a bind whose chord is taken replaces the bind that has it, or isn't made.

The defaults stay with whoever declares the actions, and the user's files hold only what the user
changed, as GNOME's keyboard shortcuts do:

- bento's own default binds ship inside bento, with its table of its own actions;
- an engine's are in its declarations, each action's `bind`;
- a shell module's are in its declarations, each action's `bind`.

`bind` is one chord, or a list. An entry of a list can be a chord, or a chord with the arguments
it runs the action with:

```js
actions: {
    "set-column-width": {
        args: [{ name: "change", type: "size" }],
        bind: [{ key: "Mod+Minus", args: ["-10%"] }, { key: "Mod+Equal", args: ["+10%"] }],
    },
    "toggle-start-menu": { bind: "Mod" },
}
```

A chord of modifiers alone, like `Mod`, runs its action as they're let go with nothing pressed in
between, so they still start other binds: in a file it's written with a `release` section.

The user's changes go where that declarer's settings are written: binds of bento's own actions
in the main config's `binds {}`, an engine's in its file's, and a shell's or a module's in its
block of the shell's file. Giving an action binds of
one's own replaces all of its default binds. An action that's turned off is written with
`unbind`, which names it the way a bind writes it:

```kdl
binds {
    Mod+Shift+S { screenshot; }
    unbind { power-off-monitors; }
    unbind { focus-workspace 1; }
}
```

Resetting an action to its defaults deletes what the user wrote for it: its binds and its
`unbind`. New defaults in a newer bento, a newer engine or a newer module reach the user, except
for the actions the user changed.

When binds of different declarers claim one chord, it goes to the narrowest declarer that binds
it: a shell module's, then the running engine's, then bento's own, since the narrower one is only
there while it runs. Within one declarer, the user's binds come before its defaults. A bind whose
chord is taken over this way is kept aside, and bento Settings and `bento validate` say which.

### bento declares its own actions

bento's native actions are declared like an engine's: one table gives each one its name, a
description and typed arguments, in the same shape as `meta.actions`, and bento's default binds
ship with it. The Binds page reads it and the engine's and the shell's declarations the same
way, and the hotkey overlay takes its titles from it.

### Declarers say which actions are important

The hotkey overlay, "Important Hotkeys", is for someone new to bento, so it's short. Whoever
declares an action can mark it `important: true`: an engine or a shell module in its
`meta.actions`, and bento in its own table. An action that isn't marked isn't important.

```js
actions: {
    "focus-left": { description: "Focus the window to the left.", bind: "Mod+Left", important: true },
}
```

The overlay lists, in this order and only while they're bound:

- the important actions, bento's, then the engine's, then the shell's, each once, titled by the
  first sentence of its description;
- the binds with a `hotkey-overlay-title`, by that title, whether their action is important or not;
- the `spawn` binds on Mod or Super.

`hotkey-overlay-title=null` on a bind hides its action from the overlay, important or not.

### Binds can be edited in bento Settings

The Binds page lists actions, each with its binds: a row per action shows its chords, several,
or "Disabled". Every action that takes no arguments has a row, bound or not, so it can be found
and reset. An action that takes arguments, like `spawn` or `focus-workspace`, has a row for each
set of arguments that has binds, or had them by default.

The page has three tabs: General for bento's actions, Engine for the running engine's, and Shell
for the running shell's. General groups bento's actions by what they do: Windows, Floating
Windows, Window Groups, Workspaces, Monitors, Screenshots & Casting, Input, Launchers, System and
Debug. Engine has one group, and Shell a group for each module, like "Start Menu" or
"Clipboard". Each tab shows how many actions it lists.

The search bar filters every tab at once and stays on the tab shown: each tab's count becomes the
number of its matches, and a tab with none is greyed out. It matches an action's title, arguments
and chords.

"Add Bind" records a chord and picks the action it runs, with its arguments and the bind's
settings. Any action can be picked, since any action can take another chord. The picker is in
the tabs' sections, General, the engine, and a heading for each module, and finds an action by
any word of its title; the shell's actions are picked under their modules, not as a bare
`shell-action`. A bind for an action that's listed already joins its row.

An action's dialog lists its binds, each with its chord, its own settings and a way to take it
off, and records another chord by pressing it. While recording, Backspace turns the action off
and Escape stops recording. "Disable" writes an `unbind`, and "Reset to Default" deletes what the
user wrote for it. An action the user bound that has no default binds is removed instead. "Reset
All" puts every action back on its defaults.

Taking a chord that's already bound says what it runs now and offers to replace that bind, which
writes an `unbind` if that leaves an action with default binds with none.

Each bind's settings are its own: binds of one action can differ in them. A default bind's
settings come with it, so editing an action keeps them, and an edit keeps whatever it doesn't
change, so settings written by hand survive.

While the page records a chord, its window inhibits bento's binds through the
keyboard-shortcuts-inhibit protocol, so bound chords reach it instead of running. Binds with
`allow-inhibiting=false` still go to bento.

Recording takes mouse and scroll triggers as well as keys: scrolling or clicking with modifiers
held records `WheelScroll…`, `TouchpadScroll…` or a mouse button, the way a key press records the
key.

Binds from included files show on the page but can't be changed there, and their rows say which
file they come from. Those files often belong to something else, like a shell that generates
them: an edit in place would be lost when it rewrites the file, and an override in the main
config only wins when the `include` comes before its `binds {}`. The parsed config remembers
which file each bind comes from.

The Engine and Shell pages don't list binds again: the last row of the group that picks the
engine or the shell says how many actions it has and how many have a bind, and opens the Binds
page on its tab.

The page lists bento's actions, the running engine's and the running shell's. It can't see the
actions of engines that aren't running: Settings never runs engine code itself, and learns an
engine's declarations only from the running one. Switching engines on the Engine page brings up
that engine's actions.
