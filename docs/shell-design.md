# The bento shell

bento's shell is everything around the workspaces. What's inside a workspace, the windows and
what engines draw with them, is bento's and the engines', see `engine-design.md`.

## The shell is a full desktop shell

The shell is the whole desktop around the workspaces: the panel, the launcher,
notifications, on-screen indicators like volume, quick settings, the bind cheatsheet and
the lock screen. It replaces other shells like Noctalia entirely, rather than living next to
them.

## bento draws the shell

The shell is drawn by bento, in the same frame as the windows, as part of one scene: its surfaces,
their glass, text and icons, and their motion. There's one clock, so a morph, its glass and its
content never get out of step, and nothing the shell does between frames can make it skip one.
bento runs the shell's animations itself; the shell says where things go, bento moves them there.

The shell's surfaces go in as many layers below and above the windows as it wants. Other programs'
surfaces keep the layers Wayland's layer-shell gives them, background, bottom, top and overlay,
with the windows between bottom and top and fullscreen windows over the top layer, as their
toolkits expect, and the shell's layers go anywhere around those. The wallpaper can be a layer of
the shell's too. What's higher gets the keyboard and the pointer first.

A shell places its surfaces the way layer-shell places other programs': held to edges at margins
from them, in the middle of the output when held to none, or beside a node of its own, as a flyout
over its button, or a point, as a menu at the pointer, on whichever side has room. A surface held
to an edge can keep room along it that the windows stay out of, and bento gives the engines what's
left as each monitor's working area.

The shell's data, sound, network, battery, notifications and the tray, comes from a program of its
own next to bento, which hands it to bento. A stuck call there never freezes the compositor.

Apps, bento's settings among them, stay GTK and libadwaita, as windows.

## bento is a Vulkan scene

bento renders with Vulkan, as one 3D scene: everything in it, windows and the shell, has a
position in depth and a 3D transform from the start. While anything moves, bento draws the whole
scene each frame, like a game; when nothing changes, it draws nothing. Fullscreen games go straight
to the display.

## The shell is a game's UI layer

The shell is built the way a game engine's UI is: bento gives it primitives, and everything else,
the shell's parts, how they look, fit together and move, is the scripts'. bento assumes no bar,
panel or other part of a shell of its own.

bento gives the shell primitives, in Rust:

- shapes, with any radius on each corner, continuous corners, borders, and a material;
- lines and paths, filled or stroked;
- text, icons, the icon theme's and the shell's own, and images;
- live copies of windows, as engines have them, for previews and switchers;
- masks: clipping to a shape, gradient fades, and masking by another node's shape or text;
- shadows, opacity, blend modes and 3D transforms;
- layout boxes, input events, text editing, scrolling, and springs.

They're drawn from distance fields where they can be, so they stay sharp at any size and every
number in them can be animated.

## The shell is written in TSX and CSS

The shell is written like a web page, in TSX with Solid: components in JSX, which run once, and
values that update exactly what reads them when they change. Styles are CSS written as typed
objects in the scripts: its flexbox, its margins, its start and end and its states, with bento's
own properties for what CSS has no word for, like materials and springs, which an editor completes
and checks like the rest. libadwaita's colours are variables: the window colours, the accent, light
and dark.

A file can hold a whole shell with its interactions, or a single module, and imports others. A
module is one file that others import by its name: the components it exports, and the state and
code they share. Some are building blocks, like buttons, flyouts and menus; others are what the
shell shows of one thing, like sound, with its volume, devices and the views of them: a status
icon, sliders, a page, a switcher and an on-screen indicator. Those views and what they share live
in one place, and every shell that has them shares them. A component's modes are its props, and
what it holds are its children. bento ships its modules and two shells built from them, so that a
module of one's own, or a change to one of bento's, is one file.

There's one shell for every monitor, and one of each module, which runs from when the shell loads
until it loads again and holds what's true for the whole desktop, like the clipboard's history. A
component is a copy in a place, one for each monitor the shell puts it on, and holds only what's
true there. Hidden on a monitor, its copy there is gone rather than running out of sight; hidden
on all of them, its module still runs, with its actions and binds.

What an action does is the module's code to decide, since bento can't tell what it'll do: open a
panel, or nothing that shows. bento tells it what it needs to decide: the current monitor, which
monitors something shows a panel on, and which of those is nearest. A panel that opens from
something only some monitors have, like the clipboard's history from the status island, opens on
the current monitor if it's there, else on the nearest that has it, and on none when none has.
The nearest is the one with the smallest gap to the current one as they're arranged on the
desktop, then the one whose middle is nearer, then the one further left, then up.

What's open holds the keyboard itself, for as long as it's there: nothing that isn't shown can
keep the keyboard from the apps.

Context menus are one of bento's modules, which any module opens, so every menu looks and works
alike. One thing is open over the desktop at a time, menus among them, but for a menu opened
from something that's open, like the rest of the tray: that stays under it until a press outside
both. A submenu opens in the menu's place, with a way back, as libadwaita's do. Menus go over the
shell, apart from its glass, in the overlay layer under other programs' overlays, like a
screenshot tool's, and the lock screen.

A box that scrolls is a style, as on the web, and bento does the rest: it draws its scrollbar, as
libadwaita's overlay scrollbars, thin, showing while the pointer is near or it scrolls, wider under
the pointer, and dragged; and where its surface would go past the output's edge, what scrolls
gives way so it fits, without scripts measuring anything. What scrolls still says how far it's
scrolled and how far it goes, for scripts that follow it.

Which shell runs is chosen the way the engine is: in bento's config, and in bento's settings,
among bento's shells and a file of one's own. bento's own shells aren't edited in place; one is
duplicated into a file of one's own to start from, saved wherever the user picks, and that file
is the shell that runs. A shell of one's own lives wherever its author keeps it, and the config
names its path. bento's modules and shells are always bento's own: nothing takes their place. A
module of one's own is a file of one's own, imported by its path, and its author keeps it up.
bento's own are worked on from a checkout of bento, which `debug { shell-scripts }` reads in
place of the built-in ones. bento reloads them when they change, without building anything or logging out. Scripts react to events
and say where things go; they never run in the per-frame loop. A script that fails leaves the last
working shell on screen and reports the error.

What a shell can use is found in an editor, from the types alone, with nothing to install: bento
keeps a copy of its modules, its shells, its API's types and Solid's in
`~/.local/share/bento/shell/`, written again when bento changes, with a `tsconfig.json` there
that a shell's own extends. bento writes nothing next to the user's files; Settings points to
how, when it makes a copy of a shell. Importing completes bento's modules, and
each module's props and every primitive are documented where they're used. The types are the one
place that says what there is; nothing else lists it.

A shell knows about every workspace, on screen or not: its windows, where each is on it, and which
are in front, and whether the overview is open. It shows what it likes of that and asks bento for
actions; placing windows is the engine's.

What the API has keeps working. What something newer does better is deprecated, and its type says
what to use in its place.

How anything moves is the scripts' too: bento moves what scripts set with springs, at the speeds
they ask for, and says when a motion settles; how things come and go, grow out of a point, turn
into each other and fade is built from that in the scripts. bento holds no choreography of its
own.

Only a new kind of primitive, or a bug in bento itself, needs bento built again. Shaders for
materials of one's own are files bento loads, like the glass shader.

## Shells declare settings and actions, as engines do

Modules and shells say what they have in their `meta`, the same way engines do: `settings` and
`actions`, each by name, with the same types, written and checked by the same code. A module that
declares neither has none.

A setting is a typed value that a module or a shell declares: a module for what it shows, like a
clock's font or the folders pinned in a start menu, which every shell with that module shares; a
shell for itself, like the height of its taskbar. Every setting declared is the user's: what's
only the shell's to choose is a prop, not a setting.

An action is something a bind can run, like switching to the next pinned sound output, with
its description and arguments, as an engine's are. A bind runs it with
`shell-action "name" args…`. The module that declares an action handles it, like the launcher's
`toggle-launcher` and the start menu's `toggle-start-menu`, so a shell without a launcher has no
action for one. bento's own list of actions has only what bento does itself. A shell program
outside bento gets the `shell-action` binds too, by name, and handles the ones it has; nothing
in bento declares those, so they're the user's own, in the main config's `binds {}`.

An action can come with binds, like the start menu's Mod alone, the launcher's Mod+D and the
clipboard's Mod+V, as engines' actions can: they're bound while the module runs, and the user's
changes to them go in the block of whoever declares them, next to its settings, the way an
engine's go in its file. How defaults, changes and chords claimed twice work is the
same for every declarer; see "Binds: defaults stay with whoever declares them" in
`engine-design.md`.

What the user chooses is a setting, and what a shell notes for itself as it's used, like Do Not
Disturb or what's been seen, is state. Something the shell writes as it's used and the user chose,
like pinned apps, is a setting.

bento's own shells keep their settings, and the user's binds for their actions, in
`~/.config/bento/shell.kdl`: a block for each module and each shell by its name, with its
settings and its binds. A module's block applies to whichever of bento's shells runs. The
file is the user's, and holds only what the user changed: the defaults stay in the shells and
their modules.

A shell of one's own is a step out of bento's defaults, and has a file of its own, chosen as it's
picked, the way a custom engine's is. Switching to it in bento Settings, by picking its file or
making a copy of one of bento's, asks where its settings come from: "Start Fresh" makes an empty
file in `~/.config/bento/shells/`, named after the shell's file, with a number if that name is
taken, and "Use a Backup…" picks a `.kdl` the user has. The config names it next to the shell,
`shell { script "~/my-shell.tsx" settings="~/.config/bento/shells/my-shell.kdl" }`. Its modules'
settings and binds under it stay in that file: what's set under it doesn't reach bento's shells,
and theirs doesn't reach it, unless the user picks `shell.kdl` itself. If its file is missing,
the shell runs on its defaults and the Shell page says so.

What a shell prefers for a module it uses, like a clock on two
lines in a taskbar, isn't a setting: it's what it places the module with, its props. A module of one's own in place of bento's has the settings of its name. State is kept
apart, in bento's state folder.

A module reads its settings as they are, and gets them again as the file changes, without a
reload. How its props and its settings go together is the module's to say, one over the other or
one changing the other. A module can change its own settings, as when an app is pinned.

bento's settings show the running shell's settings and actions, as bento hands it their
declarations, the way they show the running engine's: the actions with bento's own on the
Binds page, in its Shell tab, and a setting only on the page it names, in the group it names, like
`page: "shell", group: "Taskbar"`. Nothing shows there unless it says so: what's changed where
it shows, like pinned apps and their order, is kept as a setting all the same, and doesn't
crowd bento Settings. The pages are bento Settings' own; a declaration picks one of them and
never makes one. What pages there are is in the types an editor gets, so naming one that isn't
there is an error there. Settings that nothing declares
stay in the file, and bento says so rather than failing, so that switching shells loses nothing.

Where a shell shows each module's components is part of every module's contract, kept by bento
rather than by the modules or the shells: every shell, bento's own and one's own alike, has a
`placed` setting in its block, which shows a component, by its module and its name like
`loadouts.LoadoutPill`, only on some monitors, or not at all. It's a component's, not a module's,
since a module can export several, like the workspaces and the minimap; and it's the shell's,
since which monitor something shows on is how that shell lays itself out. Hiding a component
takes it out of the shell, along with what it opens, like the launcher; its module's actions that
need nothing shown still work, like loading a loadout with the loadouts' pill hidden. bento's
settings list the components the shell shows as it loads, parts of other parts too, and those
`placed` names that it doesn't show now, on the Shell page, each shown or hidden and kept to some
monitors.

## Materials

Each shape has a material, as on Windows:

- solid;
- mica: the wallpaper alone, blurred and tinted, never the windows behind, so it's nearly free;
- acrylic: what's behind, blurred and tinted;
- glass: what's behind, blurred and refracted through a bezel.

With bento's `plain` material, the shell's glass is blurred evenly too, without an edge to bend
or light it.

A shape's material fades with it, and a piece of glass melts no further than it's big, so one
growing out of other glass, or shrinking back into it, swells it only as much as it's there.

## bento's shells

bento ships two shells: its unix shell, islands of glass along the top, and its windows shell, a
taskbar along the bottom laid out like Windows 11's.

## The unix shell's islands float along the top

Along the top of each output float three islands of glass instead of one bar. They're inset from
the screen's edges by bento's gaps and rounded like the windows, and the wallpaper shows between
them.

They're above the windows, fullscreen ones too. While a window is fullscreen on their output, the
shell sends them up off the screen, and the pointer coming near the top edge brings them back.

- The left island shows the output's workspaces, as their numbers, or names when they have
  one, with the current one highlighted, and the minimap: a track of the active workspace with
  the part the view shows highlighted, from where bento says each tile sits, in a pill whose
  whole height of the island takes scrolls and clicks. It shows only while something is past the
  view: with every tile on screen it goes, but never from under the pointer. After them comes the loadouts' pill:
  loadouts are workspaces shown together, one on each monitor. It names the one on screen;
  the pointer on it brings out the pinned ones after it at once, without moving what's under
  the pointer, and a click opens the island into all of them. Nothing on it scrolls, since that
  would change what's on the island as it's used.
- The centre island shows the clock.
- The right island shows three parts, with a faint line between each: the tray of apps' status
  icons; quick things, like the sound output switcher and the clipboard's button; and the status
  icons (network, sound, battery and the like), which open the control center. While something is
  in use, its light comes before them, at the island's start, so that nothing else on it moves.

The islands and everything else of this shell's are at depths of their own in the overlay layer,
under other programs' overlays: each depth is drawn over the ones behind it, and glass melts only
with the glass at its depth, blurring what's behind it, the shell's own depths too. The bars, their
panels and what comes out of them are at one depth, so they melt together; menus are at one in
front of it, apart, blurring what they're over.

They don't show the focused window or a taskbar. Where one grows near another they melt together, as one piece
of glass.

## The islands' panels

The clock opens into the calendar: the time and the date, the month, and the weather where the
user is. Where they are is in bento's config, and bento's settings set it; without a place, the
weather's room has a button that opens that page of the settings.

The clock and the calendar write dates the way the system's region does, in its language, with its
first day of the week unless the user picked another, and follow the 12 or 24-hour clock that GNOME's
settings hold for every app. bento's settings are the system's, so what they set there, the time
zone, the language and the formats among it, is for every app and not the shell alone.

The right island opens into the control center, which is laid out like a modern phone's quick
settings: an easy way into bento's settings, quick actions, toggles for what matters most, what's
playing, and the notification center. Not everything is laid out at once: what has more to it
than a switch, like the networks or the sound devices, opens behind it, in the panel.

What's playing can go to a place in it, set the player's own volume, and bring the player's
window to the front, each only where the player can.

The sound page shows the outputs or the inputs, by a switch at its top. A device that's the
default, or that an app uses, is a card holding its volume and its apps, each with its own volume;
the rest are chips under the cards, and virtual devices nothing uses fold away. Devices go by short
names, like a port's or a headset's own, with the hardware under them on the default's card.
Pinning an output for the switcher is a button on every output, faint until it's pinned, then
lit. Apps follow the default unless they're moved: dragging one onto another device keeps it
there, marked by a small pin, and dropping it on the default's card makes it follow again. An app
that picks its own device has no mark, and one that can't be moved has a lock and doesn't drag.

Outputs can be combined into one, made from a chip after the others: picking two or more, then
setting the new one up, ends with Done, which goes back to the devices with the new one lit up.
A combination is an output like the others, pinned and made the default the same way, whose
page sets what each of its outputs plays (the same, front, back, lows or highs), the ratio
between them, and their delays when they aren't kept in sync by themselves. Its volume is the one
volume: the ratio is a bar split into a segment per output, shares in whole percents with nubs to
drag between them, and under it each output's effective volume. The ratio is the outputs' own
volumes, the biggest share at full, so nothing but the sound server keeps a volume.

Each output has an equalizer of its own, opened from its card: on or off, presets, and ten
bands. The others keep their own curves.

The control center's screenshot and screen recording buttons run bento's `screenshot` and
`toggle-screen-recording`, the capture commands bento's settings set, as Print does.

A sound output can be pinned. While any are, the right island has a button that switches to the
next pinned one, as a bind can too. Its clipboard button opens the clipboard's history.

A bind opens an editor for the focused workspace: its name changes as it's typed, and the
editor takes the name away and puts it back.

## The unix shell is made of glass

The unix shell, the islands, their panels, the launcher and notifications, is glass: it blurs and
refracts what's behind it, and has a light edge highlight.

The glass, like every material, is bento's, the same behind the shell as behind apps, and bento's
settings set it. bento shades it towards libadwaita's window colour, light or dark with the system style, so
text and icons read on any wallpaper or window; the shell adds no tint of its own. The shell's
highlights use libadwaita's accent colour, so the shell matches the settings app and GTK apps.

## Islands morph into their panels

An island becomes its panel: clicking the clock morphs the centre island itself into the
calendar, and closing it morphs it back, one piece of glass changing shape rather than a panel
growing out of the clicked spot. Quick settings is the right island's panel. The motion is
restrained, with no overshoot.

## Notifications drip out of the right island

In the unix shell, notifications and toasts show at the top right of the screen, out of the right
island: each one
melts down out of it like a drop of liquid, pulls away and settles into its toast, and goes back
up into it the same way when it's dismissed. It has to feel like one liquid, never like a second
panel sliding out of the first.

Settled, notifications are apart, with a gap between each. Each has a close button, as in the
notification center, and dragging one to the left or the right dismisses it too.

These have one standard look, critical ones too: what tells a critical one apart is its sound.
There's one for normal notifications, a more urgent one for critical ones and none for low ones,
unless the app picks its own or asks for silence. Do Not Disturb silences all but critical ones, the
ones that still show, and bento's settings turn the sounds off.

The notification center is where one is read in full, up to a reasonable length: there each one is
collapsed to a line of title and one of text, and one that's cut short expands. Only the newest four
show at once, with a count of the rest that opens the notification center.

## On-screen indicators show at the bottom

On-screen indicators, like volume, brightness and caps lock, show at the bottom middle of the
screen, as on Windows 11. Each grows out of nothing and shrinks back into nothing.

## The launcher is a centred palette

The unix shell's launcher is a glass search field with its results, in the middle of the screen,
apart from the islands. It grows out of nothing and shrinks back into nothing, like the on-screen
indicators. It's keyboard first: typing finds apps.

## The password prompt is a dialog over everything

When an app needs admin rights, bento asks who's there itself, with one prompt that both of its
shells share. It's a dialog of glass in the middle of the current output, in front of other
programs' overlays, with the desktop dark behind it on every output. It keeps the keyboard until it's
answered or refused with Cancel or Escape; a press beside it does nothing, so that a stray one
doesn't refuse it.

It shows what's asked as polkit words it, whole, with the command or the action it's for, and who's
asked. Where more than one user can answer, that's a list that opens in place, with the user
themself first asked if they can. What else the system's login asks for, like a fingerprint or a
one-time code, shows as it words it.

A password never reaches the shell's scripts or the data program: the scripts show dots, and bento
hands what's typed to polkit's helper itself. The data program is only what polkit asks through. A
shell without the prompt, or one where it's hidden, leaves asking to another program, and so does
bento where another one does it already.

## The windows shell is a taskbar

Along the bottom of each output runs a taskbar, in the top layer, so fullscreen windows cover it.
In its middle, or on its left as its settings say, are the start button, a button for the
overview, and a button for each app pinned to it and each app with open windows, lit while one
of them has the focus, with a mark for each of its windows. Resting on an app's button shows live
previews of its windows over it, and a click goes to them. A right click opens the app's menu, which pins it and closes its
windows, and a button dragged among the others stays where it's left; the pinned keep their
order. At its end, in three parts with a faint line
between each, are the tray; quick things, like the sound output switcher and the clipboard's
button; and quick settings, with the clock that opens the notification center and the month.
Then a sliver shows the desktop.

The overview's button says where one is: its icon has a pip beside it for each workspace, stacked
as workspaces are, and the current one's name, or "Workspace 2" for one without. The name takes
the room it needs, and is cut off as that changes rather than shortened. A click opens the
overview, and the icon is filled while it's open, and a right click renames the workspace or
takes its name away. Scrolling over the button goes through the
workspaces, and resting on it shows previews of all of them, with their names. Scrolling keeps the
previews away for a moment and no more: once it's stopped, resting shows them again. The names, the
pips, the previews and the scrolling can each be turned off, and the workspace's number can be shown
in the icon, which it isn't by default.

The start menu comes out of the start button: around it on a taskbar in the middle, and from its
left edge on one to the left. It finds apps the way the launcher does. Otherwise it shows the apps
pinned to it, some in groups of apps, and under them the files opened lately, which a setting
turns off, with all the apps from A to Z a step away. Along its bottom are the user, with their
name and picture, buttons for folders, bento's settings and the power menu. The folders are a
setting, the user's standard folders by default, and one that isn't there has no button; the
standard folders have their own icons, known by where they are, not by their names.

A folder setting is a path, or one of the user's standard folders by the name `user-dirs.dirs`
gives it, like `$XDG_DOCUMENTS_DIR`, so that a default names the right folder in every language.
The start menu's pins are a setting of a type of their own, written as children:
`pinned { app "firefox"; group "Games" { app "steam"; }; }`. Structured settings, like the
loadouts, are a generic type any module can declare, records, rather than one type per module:
a list of children named for what they are, their fields as properties and children. Quick settings and the notification center are the control center's parts, each
coming out of its button. Every panel over the taskbar comes out the same distance from its edge,
close enough to melt into it as one piece, never so far that it half melts. Each slides out of
the taskbar's edge as if from behind it, and back in, its glass flowing out of the taskbar's. Notifications come up over the taskbar's end.

## What's in use shows, and stops from there

While an app sees the screen, hears a microphone or has a camera, both shells show it with one lit
button, an icon in it for each of the three. It's orange, apart from the accent, which is what's
on. It isn't in the control center or among the status icons, where it'd be missed. A microphone
that's muted isn't lit, and its icon stays, faint, so that it can be unmuted.

The button opens what's in use by app: a card each, with a line for each thing the app uses, since
when, and a button that says what stopping it does. Each stops in the lightest way there is: the
cast alone, muting the app, and ending the program only where nothing else stops it. Ending is red
and asks first, in the card, since it stops everything on it.

Over a fullscreen window, which hides the button, an on-screen indicator says what began, for a few
seconds. Nothing stays over the window, so that a game goes straight to the display while a voice
chat hears the microphone.

The data program finds what's in use and keeps its history, whichever shell runs. The history is on
by default, for 30 days, and never has a window's title. bento's settings show it all on Privacy,
the latest first, and each app's own on the app's page.

## The tray

The tray holds apps' status icons. The ones pinned to it show; the rest are behind a chevron, in
a flyout that opens on the tray's side. A click activates an icon, and a right click opens its
app's menu, in bento's own menu, with a way to pin the icon or take it off. Which icons are
pinned is kept, as pinned apps are, and isn't listed in bento's settings.

## Files are found by their names

`bento:modules/files` finds files, and shows nothing itself: the launcher, start menu or whatever
else imports it decides when to search, what to do with the files and how they look. The data
program looks for them with `fd` rather than keeping an index, so it finds them by name, not by
what's in them.

What fits best is first: a name that is what's typed, then one that starts with it, then one with
a word that does, then one with it anywhere. Those that fit alike go by when they were last opened,
then by how few folders deep they are, then by the shortest name.

The launcher and the start menu search apps and files together, in one list: apps, then files,
each up to four, with "Show All" to see the rest of one in place. A kind that's alone takes the
room of both. Files come after apps have shown, so they only ever add rows underneath, and the
first row is selected, never moving as they come. When no app's name matches, only its
description, files go first, and nothing shows until they're there. In the launcher only the
second kind has a header; the start menu has one for each. Up and Down go through the list, Tab
goes to the next kind, Enter opens, and Ctrl+Enter shows a file in its folder, as the selected
file's button does.

A Files pill at the end of the field searches files and folders alone, and `/`, typed anywhere,
switches it, since no name has one; Backspace in an empty field turns it off. The field says so:
"Search apps, or / for files and folders", and "Search files and folders" while the pill is lit.
Each search starts with it off. Without `fd` there's no pill, and the field says "Search apps".

Search has settings on the Shell page: whether files are found along with apps, which the pill and
`/` still do when it's off; the folders searched, the home folder unless it says, and with none,
files aren't found at all; and the folders left out. Folders are picked with the folder chooser, and a folder already listed isn't listed
again. Each folder is read once: one in another that's searched is read with it, unless one left
out is between them. The most specific wins, so a folder both searched and left out is left out.

## bento starts the shell's data program

bento starts the shell's data program, `bento-services`, and hands it a private connection: only
it feeds the shell, and gets the shell's commands and events. The shell bento draws can be turned
off in the config for another one, Noctalia or any other, which bento starts the same way, as the
program with that private connection. Other programs keep bento's public socket.

## The bind cheatsheet

Holding Mod alone for a moment shows a cheatsheet of pinned binds. bento notices the
gesture, since only it sees the keys, and shows the cheatsheet, then hides it when Mod is let
go or another key is pressed.

Which binds are pinned is bento's, in its config, next to the binds themselves, and
bento's settings pin and unpin them. The shell gets the pinned binds with their chords and
descriptions from bento, so they stay the same whichever shell runs.
