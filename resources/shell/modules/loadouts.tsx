// Loadouts: workspaces that go together, one on each monitor, shown together in one go. Loading
// one moves each of its workspaces to its monitor and shows it there, making any that's missing
// by naming the empty workspace at the end of its monitor. They're kept by their workspaces'
// names, so they last from one session to the next. Saving one keeps what the monitors show now,
// naming the workspaces that have no name yet after it.
//
// Pinned ones have a button of their own beside the workspaces, lit while they show, and the
// rest are a click away in the panel, where they're saved, renamed, pinned and taken away. A
// bind loads one by its name: `load-loadout "Work"`.

import {
  action, currentOutput, notify, onAction, outputs, useModule, windows, workspaces,
  type Meta, type OutputName, type RecordValue,
} from "bento";
import { createSignal, For, Show } from "solid-js";
import { openMenu, type MenuItem } from "bento:modules/menu";
import { ACTIVE, Button, Heading, Note, popup } from "bento:modules/ui";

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
          description: "Whether it has a button of its own beside the workspaces.",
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

const save = (list: Loadout[]) =>
  setSetting(
    "saved",
    list.map((one) => ({
      name: one.name,
      pinned: one.pinned,
      places: one.places.map((place) => ({ workspace: place.workspace, monitor: place.monitor })),
    })),
  );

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

/** Whether its workspaces are the ones its monitors show. */
export function showing(loadout: Loadout) {
  const places = placesOf(loadout);
  return (
    places.length > 0 &&
    places.every((place) =>
      workspaces(place.monitor).some((ws) => ws.active && same(ws.name, place.workspace)),
    )
  );
}

/** Shows `loadout`: each of its workspaces on its monitor, the missing ones made, and the focus
 * left on `output`, the current one unless it says. `swapped` puts its workspaces the other way
 * around across its monitors. */
export function load(loadout: Loadout, options: { swapped?: boolean; output?: OutputName | null } = {}) {
  let places = placesOf(loadout);
  if (options.swapped) {
    const names = places.map((place) => place.workspace).reverse();
    places = places.map((place, index) => ({ ...place, workspace: names[index] }));
  }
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

/** Saves what the monitors show now as a new loadout, and gives its place in the list. */
export function saveCurrent(): number {
  const list = loadouts();
  let n = list.length + 1;
  while (list.some((one) => same(one.name, `Loadout ${n}`))) n++;
  const name = `Loadout ${n}`;
  save([...list, { name, pinned: false, places: capture(name) }]);
  return list.length;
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

/** What a right click on a loadout offers. `onRename` starts renaming it where it shows. */
function loadoutMenu(index: number, output: OutputName, onRename?: () => void): MenuItem[] {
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
    icon: "ph-map-pin-symbolic",
    run: () => change(index, { pinned: !loadout.pinned }),
  });
  if (onRename) items.push({ label: "Rename", icon: "document-edit-symbolic", run: onRename });
  items.push("separator");
  items.push({
    label: "Remove",
    icon: "user-trash-symbolic",
    danger: true,
    run: () => save(loadouts().filter((_, at) => at !== index)),
  });
  return items;
}

/** The pinned loadouts' buttons, each lit while it shows, and the button that opens the rest,
 * for a shell's bar. A right click on a pinned one opens its menu. */
export function PinnedLoadouts(props: { output: OutputName; open?: boolean; onOpen: () => void }) {
  const pinned = () =>
    loadouts()
      .map((loadout, index) => ({ loadout, index }))
      .filter(({ loadout }) => loadout.pinned);
  return (
    <box style={{ flexDirection: "row", alignItems: "center", gap: 2 }}>
      <For each={pinned()}>
        {(entry) => (
          <box
            style={{
              flexDirection: "row", height: 26, borderRadius: 13, padding: [0, 10],
              alignItems: "center", justifyContent: "center", cursor: "pointer",
              background: showing(entry.loadout) ? ACTIVE : undefined,
              ":hover": showing(entry.loadout) ? undefined : { background: "fg/0.12" },
            }}
            onClick={() => load(entry.loadout, { output: props.output })}
            onRightClick={(event) => openMenu(event, loadoutMenu(entry.index, props.output))}
          >
            <text
              style={{
                fontWeight: 600, lineClamp: 1,
                color: showing(entry.loadout) ? "#ffffff" : "fg",
              }}
            >
              {entry.loadout.name}
            </text>
          </box>
        )}
      </For>
      <Button
        icon="ph-squares-four-symbolic"
        active={props.open}
        style={{ height: 26, borderRadius: 13 }}
        onClick={() => props.onOpen()}
      />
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
      <Show when={loadouts().length === 0}>
        <Note>Save what your monitors show now, to come back to it in one click.</Note>
      </Show>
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
              <box style={{ flexDirection: "column", flexGrow: 1, flexShrink: 1, minWidth: 0 }}>
                <Show
                  when={renaming() === index()}
                  fallback={
                    <text style={{ fontWeight: showing(loadout) ? 700 : 600, lineClamp: 1 }}>
                      {loadout.name}
                    </text>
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
                icon="ph-map-pin-symbolic"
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
