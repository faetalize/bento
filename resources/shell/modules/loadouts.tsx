// Loadouts: workspaces that go together, one on each monitor, shown together in one go. Loading
// one moves each of its workspaces to its monitor and shows it there, making any that's missing
// by naming the empty workspace at the end of its monitor. They're kept by their workspaces'
// names, so they last from one session to the next. Saving one keeps what the monitors show now,
// naming the workspaces that have no name yet after it.
//
// In the bar they're one pill, which names the loadout on screen. The pointer on it brings out the
// pinned ones beside it, to load with a click, and a click on the pill opens all of them, where
// they're saved, renamed, pinned and taken away. A right click loads one with its workspaces
// swapped across its monitors; one showing swapped is still known as itself, with a mark, and a
// right click on the pill puts it back. A bind loads one by its name: `load-loadout "Work"`.

import {
  action, after, currentOutput, notify, onAction, outputs, useModule, windows, workspaces,
  type Meta, type OutputName, type RecordValue,
} from "bento";
import { createSignal, For, Show } from "solid-js";
import { openMenu, type MenuItem } from "bento:modules/menu";
import { Button, Divider, Heading, popup } from "bento:modules/ui";

export const meta = {
  settings: {
    saved: {
      type: "record",
      item: "loadout",
      description: "Workspaces to show together, one on each monitor.",
      fields: {
        name: { type: "string", description: "What it's called, which binds load it by." },
        pinned: {
          type: "boolean",
          default: false,
          description: "Whether it comes out beside the loadouts' pill when the pointer is on it.",
        },
        places: {
          type: "record",
          item: "place",
          fields: {
            workspace: { type: "string", description: "The workspace, by its name." },
            monitor: {
              type: "string",
              description: 'The monitor it goes on, by its connector, like "DP-1".',
            },
          },
        },
      },
    },
  },
  actions: {
    "load-loadout": {
      description: "Show a loadout's workspaces on their monitors.",
      args: [
        { name: "name", type: "string", description: "The loadout's name." },
        {
          name: "swapped",
          type: "boolean",
          default: false,
          description: "With its workspaces the other way around across its monitors.",
        },
      ],
    },
    "toggle-loadouts": { description: "Show or hide the loadouts." },
  },
} satisfies Meta;

const { settings, setSetting } = useModule(import.meta, meta);

export type Loadout = RecordValue<typeof meta.settings.saved.fields>;
type Place = { workspace: string; monitor: string };

/** The saved loadouts, in order. */
export const loadouts = (): Loadout[] => settings.saved;

/** Writes `list` as the saved loadouts. bento refuses while the file's list has a mistake, which
 * would read as none, rather than lose the rest: it says why, for it to be fixed. */
function save(list: Loadout[]) {
  try {
    setSetting(
      "saved",
      list.map((one) => ({
        name: one.name,
        pinned: one.pinned,
        places: one.places.map((place) => ({ workspace: place.workspace, monitor: place.monitor })),
      })),
    );
  } catch (err) {
    notify("Loadouts aren't saved", String((err as Error)?.message ?? err), "dialog-warning-symbolic");
  }
}

const same = (a: string | null | undefined, b: string) => (a ?? "").toLowerCase() === b.toLowerCase();

/** Every workspace, with the monitor it's on. */
const everywhere = () =>
  outputs().flatMap((output) => workspaces(output).map((ws) => ({ ...ws, output })));

/** Whether a workspace is called `name` already: names are told apart without their case. */
const taken = (name: string) => everywhere().some((ws) => same(ws.name, name));

/** `base`, or `base-2`, `base-3` and on, whichever no workspace has and `also` doesn't hold. */
function freeName(base: string, also: string[]) {
  const free = (name: string) => !taken(name) && !also.some((other) => same(other, name));
  if (free(base)) return base;
  for (let n = 2; ; n++) if (free(`${base}-${n}`)) return `${base}-${n}`;
}

/** Its places, one for each monitor: written twice, the last counts. */
function placesOf(loadout: Loadout): Place[] {
  const byMonitor = new Map<string, Place>();
  for (const place of loadout.places) {
    if (place.workspace && place.monitor) byMonitor.set(place.monitor, place);
  }
  return [...byMonitor.values()];
}

/** Its places, or with `swapped`, its workspaces the other way around across its monitors. */
function arranged(loadout: Loadout, swapped: boolean): Place[] {
  const places = placesOf(loadout);
  if (!swapped) return places;
  const names = places.map((place) => place.workspace).reverse();
  return places.map((place, index) => ({ ...place, workspace: names[index] }));
}

const shows = (places: Place[]) =>
  places.length > 0 &&
  places.every((place) =>
    workspaces(place.monitor).some((ws) => ws.active && same(ws.name, place.workspace)),
  );

/** How its monitors show it: as it's saved, swapped, or not at all. One with a single monitor is
 * never swapped. */
export function showing(loadout: Loadout): "saved" | "swapped" | null {
  if (shows(arranged(loadout, false))) return "saved";
  if (placesOf(loadout).length > 1 && shows(arranged(loadout, true))) return "swapped";
  return null;
}

/** Shows `loadout`: each of its workspaces on its monitor, the missing ones made, and the focus
 * left on `output`, the current one unless it says. `swapped` puts its workspaces the other way
 * around across its monitors. */
export function load(loadout: Loadout, options: { swapped?: boolean; output?: OutputName | null } = {}) {
  const places = arranged(loadout, options.swapped ?? false);
  const connected = outputs();
  const away = places.filter((place) => !connected.includes(place.monitor));
  if (away.length > 0) {
    const which = away.map((place) => place.monitor).join(", ");
    notify(loadout.name, `${which} isn't connected, so it's left out.`, "video-display-symbolic", {
      transient: true,
    });
  }
  const shown: { id: number; monitor: string }[] = [];
  for (const place of places.filter((one) => connected.includes(one.monitor))) {
    const ws = everywhere().find((one) => same(one.name, place.workspace));
    if (ws) {
      if (ws.output !== place.monitor) {
        action("move-workspace-to-monitor", [place.monitor], { workspace: ws.id });
      }
      shown.push({ id: ws.id, monitor: place.monitor });
      continue;
    }
    // Missing, it's made of the empty workspace that bento keeps at the end of the monitor.
    const empty = [...workspaces(place.monitor)]
      .reverse()
      .find((one) => one.name === null && !windows().some((win) => win.workspace === one.id));
    if (!empty) continue;
    action("set-workspace-name", [place.workspace], { workspace: empty.id });
    shown.push({ id: empty.id, monitor: place.monitor });
  }
  // The focus goes to where it was asked for last, so it stays there.
  const here = options.output ?? currentOutput();
  shown.sort((a, b) => Number(a.monitor === here) - Number(b.monitor === here));
  for (const one of shown) action("focus-workspace", [], { workspace: one.id });
  if (here && shown.length > 0 && !shown.some((one) => one.monitor === here)) {
    action("focus-monitor", [here]);
  }
}

/** What the monitors show now, as places, naming the workspaces without a name after `name`. */
function capture(name: string): Place[] {
  const given: string[] = [];
  return outputs().flatMap((monitor) => {
    const ws = workspaces(monitor).find((one) => one.active);
    if (!ws) return [];
    let workspace = ws.name;
    if (workspace === null) {
      workspace = freeName(name, given);
      given.push(workspace);
      action("set-workspace-name", [workspace], { workspace: ws.id });
    }
    return [{ workspace, monitor }];
  });
}

/** Saves what the monitors show now as a new loadout, and gives its place in the list, or null when
 * it isn't saved. */
export function saveCurrent(): number | null {
  const list = loadouts();
  let n = list.length + 1;
  while (list.some((one) => same(one.name, `Loadout ${n}`))) n++;
  const name = `Loadout ${n}`;
  save([...list, { name, pinned: false, places: capture(name) }]);
  return loadouts().length > list.length ? list.length : null;
}

/** Changes the loadout at `index`. */
function change(index: number, changes: Partial<Loadout>) {
  save(loadouts().map((one, at) => (at === index ? { ...one, ...changes } : one)));
}

/** Its workspaces and monitors, in a few words. */
const summary = (loadout: Loadout) =>
  placesOf(loadout)
    .map((place) => `${place.workspace} on ${place.monitor}`)
    .join(" · ") || "No workspaces";

onAction("load-loadout", ({ output, args }) => {
  const [name, swapped] = args;
  const loadout = loadouts().find((one) => same(one.name, name ?? ""));
  if (!loadout) {
    notify("Loadouts", `There's no loadout called “${name ?? ""}”.`, "dialog-warning-symbolic", {
      transient: true,
    });
    return;
  }
  load(loadout, { swapped: swapped === "true", output });
});

onAction("toggle-loadouts", ({ output }) => {
  popup.toggle(`loadouts:${output ?? currentOutput() ?? outputs()[0]}`);
});

/** What a right click on a loadout in the panel offers. `onRename` starts renaming it there. */
function loadoutMenu(index: number, output: OutputName, onRename: () => void): MenuItem[] {
  const loadout = loadouts()[index];
  if (!loadout) return [];
  const items: MenuItem[] = [];
  if (placesOf(loadout).length > 1) {
    items.push({
      label: "Load Swapped",
      icon: "object-flip-horizontal-symbolic",
      run: () => load(loadout, { swapped: true, output }),
    });
  }
  items.push({
    label: "Save Current Workspaces",
    icon: "document-save-symbolic",
    run: () => change(index, { places: capture(loadout.name) }),
  });
  items.push({
    label: loadout.pinned ? "Unpin" : "Pin",
    icon: "view-pin-symbolic",
    run: () => change(index, { pinned: !loadout.pinned }),
  });
  items.push({ label: "Rename", icon: "document-edit-symbolic", run: onRename });
  items.push("separator");
  items.push({
    label: "Remove",
    icon: "user-trash-symbolic",
    danger: true,
    run: () => save(loadouts().filter((_, at) => at !== index)),
  });
  return items;
}

// How long the pinned ones stay out after the pointer leaves, so that passing over the pill's
// edge doesn't fold it, in milliseconds.
const LINGER = 350;

/** The loadouts' pill, for a shell's bar: the loadout on screen, if one is, which a click opens
 * all of them from (`onOpen`) and a right click loads swapped. The pointer on it brings out the
 * pinned ones after it, at once; what's under the pointer never moves, and one picked folds them
 * back in its place. `open` says the loadouts are open, which the pill doesn't come out over. */
export function LoadoutPill(props: { output: OutputName; open?: boolean; onOpen: () => void }) {
  const [near, setNear] = createSignal(false);
  let leaving: (() => void) | null = null;
  const shown = () => loadouts().find((loadout) => showing(loadout) !== null);
  const swapped = () => {
    const loadout = shown();
    return loadout !== undefined && showing(loadout) === "swapped";
  };
  const others = () => loadouts().filter((loadout) => loadout.pinned && loadout !== shown());
  const out = () => near() && !props.open && others().length > 0;
  return (
    <box
      style={{
        flexDirection: "row", alignItems: "center", height: 26, borderRadius: 13,
        paddingLeft: 7, paddingRight: out() ? 2 : shown() ? 10 : 9, cursor: "pointer",
        background: out() ? "fg/0.1" : "fg/0.07",
        ":hover": out() ? undefined : { background: "fg/0.14" },
      }}
      onHover={({ inside }) => {
        leaving?.();
        leaving = null;
        if (inside) setNear(true);
        else leaving = after(LINGER, () => setNear(false));
      }}
    >
      <box
        style={{ flexDirection: "row", alignItems: "center", gap: 6, height: 26 }}
        onClick={() => {
          setNear(false);
          props.onOpen();
        }}
        // The other way around from how it shows: swapped, or back as it's saved.
        onRightClick={() => {
          const loadout = shown();
          if (loadout) load(loadout, { swapped: !swapped(), output: props.output });
        }}
      >
        <image icon="ph-squares-four-symbolic" style={{ color: shown() ? "fg" : "fg/0.6" }} />
        <Show when={shown()}>
          <text style={{ fontWeight: 600, lineClamp: 1 }}>{shown()!.name}</text>
        </Show>
        <Show when={swapped()}>
          <image icon="object-flip-horizontal-symbolic" size={14} style={{ color: "fg/0.7" }} />
        </Show>
        <image icon="pan-down-symbolic" size={12} style={{ color: "fg/0.6" }} />
      </box>
      <Show when={out()}>
        <box
          style={{ flexDirection: "row", alignItems: "center", gap: 0, marginLeft: 6 }}
          enter={{ opacity: 0, blur: 3 }}
          exit={{ opacity: 0, blur: 3 }}
        >
          <Divider length={14} style={{ marginRight: 4 }} />
          <For each={others()}>
            {(loadout) => (
              <box
                style={{
                  flexDirection: "row", alignItems: "center", height: 22, borderRadius: 11,
                  padding: [0, 9], color: "fg/0.78",
                  ":hover": { background: "fg/0.12", color: "fg" },
                }}
                onClick={() => {
                  setNear(false);
                  load(loadout, { output: props.output });
                }}
                onRightClick={() => {
                  setNear(false);
                  load(loadout, { swapped: true, output: props.output });
                }}
              >
                <text style={{ fontWeight: 600, lineClamp: 1 }}>{loadout.name}</text>
              </box>
            )}
          </For>
        </box>
      </Show>
    </box>
  );
}

const WIDTH = 340;

/** The loadouts, to load with a click, and to save, rename, pin and take away. `onLoaded` hears
 * one loaded from it. */
export function LoadoutsPanel(props: { output: OutputName; onLoaded?: () => void }) {
  // The one being renamed, by its place in the list.
  const [renaming, setRenaming] = createSignal<number | null>(null);
  const rename = (index: number, typed: string) => {
    setRenaming(null);
    const name = typed.trim();
    const clash = loadouts().some((one, at) => at !== index && same(one.name, name));
    if (name && !clash) change(index, { name });
  };
  return (
    <box style={{ flexDirection: "column", gap: 10, width: WIDTH }}>
      <box style={{ flexDirection: "row", alignItems: "center", gap: 8, paddingLeft: 12 }}>
        <box style={{ flexGrow: 1 }}>
          <Heading>Loadouts</Heading>
        </box>
        <Button
          icon="list-add-symbolic"
          label="Save Current"
          style={{ background: "fg/0.08" }}
          onClick={() => setRenaming(saveCurrent())}
        />
      </box>
      <box style={{ flexDirection: "column", gap: 2 }}>
        <For each={loadouts()}>
          {(loadout, index) => (
            <box
              style={{
                flexDirection: "row", alignItems: "center", gap: 8, minHeight: 44,
                padding: [5, 5, 5, 12], borderRadius: 12, cursor: "pointer",
                background: showing(loadout) ? "fg/0.1" : undefined,
                ":hover": { background: "fg/0.14" },
              }}
              onClick={() => {
                if (renaming() === index()) return;
                load(loadout, { output: props.output });
                props.onLoaded?.();
              }}
              onRightClick={(event) =>
                openMenu(event, loadoutMenu(index(), props.output, () => setRenaming(index())))
              }
            >
              <Show when={showing(loadout)}>
                <image icon="object-select-symbolic" style={{ color: "accent" }} />
              </Show>
              <box style={{ flexDirection: "column", flexGrow: 1, flexShrink: 1, minWidth: 0 }}>
                <Show
                  when={renaming() === index()}
                  fallback={
                    <box style={{ flexDirection: "row", alignItems: "center", gap: 6, minWidth: 0 }}>
                      <box style={{ flexShrink: 1, minWidth: 0 }}>
                        <text style={{ fontWeight: showing(loadout) ? 700 : 600, lineClamp: 1 }}>
                          {loadout.name}
                        </text>
                      </box>
                      <Show when={showing(loadout) === "swapped"}>
                        <image
                          icon="object-flip-horizontal-symbolic"
                          size={14}
                          style={{ color: "fg/0.7", flexShrink: 0 }}
                        />
                      </Show>
                    </box>
                  }
                >
                  <box style={{ padding: [2, 8], margin: [0, -8], borderRadius: 8, background: "fg/0.08" }}>
                    <input
                      value={loadout.name}
                      placeholder="Name"
                      autofocus
                      onSubmit={(typed) => rename(index(), typed)}
                      onKey={(event) => {
                        if (!event.pressed || event.key !== "Escape") return false;
                        setRenaming(null);
                        return true;
                      }}
                    />
                  </box>
                </Show>
                <text style={{ fontSize: 12, color: "fg/0.6", lineClamp: 1 }}>{summary(loadout)}</text>
              </box>
              <Button
                icon="view-pin-symbolic"
                active={loadout.pinned}
                style={{ height: 30, borderRadius: 15 }}
                onClick={() => change(index(), { pinned: !loadout.pinned })}
              />
              <Button
                icon="view-more-symbolic"
                style={{ height: 30, borderRadius: 15 }}
                onClick={(event) =>
                  openMenu(event, loadoutMenu(index(), props.output, () => setRenaming(index())))
                }
              />
            </box>
          )}
        </For>
      </box>
    </box>
  );
}
