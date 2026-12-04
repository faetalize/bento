// The workspaces of an output: their buttons, as numbers or names, the current one lit, and the
// minimap of the one on screen, in a pill.

import { action, outputSize, useOutput, windows, workspaces, type Workspace } from "bento";
import { createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import { openMenu, type MenuItem } from "bento:modules/menu";
import { ACTIVE, ISLAND } from "bento:modules/ui";
import { canEditWorkspaces, openWorkspaceEditor } from "bento:modules/workspace-editor";

/** What a workspace is called: its name, or which it is on its output. */
export const workspaceName = (ws: Workspace) => ws.name ?? `Workspace ${ws.index + 1}`;

/** What a right click on a workspace offers: renaming it, where the shell placed the editor, and
 * taking its name away. An empty workspace goes away with its name. */
export function workspaceMenu(ws: Workspace): MenuItem[] {
  const items: MenuItem[] = [];
  if (canEditWorkspaces()) {
    items.push({ label: "Rename", icon: "document-edit-symbolic", run: () => openWorkspaceEditor(ws) });
  }
  if (ws.name !== null) {
    items.push({
      label: "Unname",
      icon: "user-trash-symbolic",
      run: () => action("unset-workspace-name", [], { workspace: ws.id }),
    });
  }
  return items;
}

/** The output's workspaces, a click going to one and a right click opening its menu. */
export function Workspaces() {
  const output = useOutput();
  return (
    <box style={{ flexDirection: "row", gap: 2 }}>
      <For each={workspaces(output)}>
        {(ws) => (
          <box
            style={{
              flexDirection: "row", minWidth: 26, height: 26, borderRadius: 13,
              padding: [0, ws.name ? 9 : 0], alignItems: "center", justifyContent: "center",
              background: ws.active ? ACTIVE : undefined, cursor: "pointer",
              ":hover": ws.active ? undefined : { background: "fg/0.12" },
            }}
            onClick={() => action("focus-workspace", [], { workspace: ws.id })}
            onRightClick={(event) => {
              const items = workspaceMenu(ws);
              if (items.length > 0) openMenu(event, items);
            }}
          >
            <text
              style={{
                fontWeight: 700, fontVariantNumeric: "tabular-nums",
                color: ws.active ? "#ffffff" : "fg",
              }}
            >
              {ws.name ?? String(ws.index + 1)}
            </text>
          </box>
        )}
      </For>
    </box>
  );
}

const MAP_HEIGHT = 14;
// How wide the minimap gets: a workspace wider than that is squeezed in.
const MAP_WIDTH = 120;
// The pill the minimap sits in, as tall as a workspace's button, and the room around the map in it.
const PILL = 26;
const PILL_ROOM = 6;
// How much scrolling over the minimap moves the focus by one column.
const SCROLL_STEP = 15;

/** The tile next to the focused one in `tiles`, to the right with `side` 1 and to the left with
 * -1: the nearest that starts further that way, and of those the one nearest its height. With
 * none focused, the first or the last. */
function beside(tiles: any[], side: number) {
  const active = tiles.find((tile) => tile.active);
  const sorted = [...tiles].sort((a, b) => a.x - b.x || a.y - b.y);
  if (!active) return side > 0 ? sorted[0] : sorted[sorted.length - 1];
  const further = sorted.filter((tile) => (tile.x - active.x) * side > 0.5);
  if (further.length === 0) return null;
  const column = side > 0 ? further[0].x : further[further.length - 1].x;
  return further
    .filter((tile) => Math.abs(tile.x - column) < 0.5)
    .sort((a, b) => Math.abs(a.y - active.y) - Math.abs(b.y - active.y))[0];
}

/** Runs `run` as what holds it goes. */
function WhenGone(props: { run: () => void }) {
  onCleanup(() => props.run());
  return null;
}

/** The tile in `tiles` nearest to the point `x`, `y` on the workspace. */
function nearest(tiles: any[], x: number, y: number) {
  const away = (tile: any) =>
    Math.hypot(
      Math.max(tile.x - x, 0, x - (tile.x + tile.w)),
      Math.max(tile.y - y, 0, y - (tile.y + tile.h)),
    );
  return [...tiles].sort((a, b) => away(a) - away(b))[0] ?? null;
}

/** The output's workspace as a track in a pill: its tiles where they sit, with the part the view
 * shows marked, and the focused one lit. The whole height of the island over the pill takes the
 * pointer, so it's scrolled and clicked without aiming: scrolling moves the focus along the
 * columns, and a click focuses the window nearest to it. Without tiles it takes no room, and with
 * every tile on screen, nothing being past the view to show, it goes too, once the pointer isn't
 * on it, so that it never goes from under a scroll. */
export function Minimap() {
  const output = useOutput();
  const tiles = createMemo(() => {
    const shown = workspaces(output).find((ws) => ws.active);
    return windows()
      .filter((win) => win.workspace === shown?.id && win.rect && !win.floating)
      .map((win) => ({
        id: win.id, active: win.active,
        x: win.rect!.x, y: win.rect!.y, w: win.rect!.width, h: win.rect!.height,
      }))
      .filter((tile) => tile.w > 0 && tile.h > 0);
  });
  const shape = createMemo(() => {
    const view = outputSize(output);
    const list = tiles();
    if (!view || list.length === 0 || !(view.width > 0) || !(view.height > 0)) return null;
    // The canvas spans the tiles and the view, which starts at zero.
    const { width: viewWidth, height: viewHeight } = view;
    const start = Math.min(0, ...list.map((tile: any) => tile.x));
    const end = Math.max(viewWidth, ...list.map((tile: any) => tile.x + tile.w));
    const tall = MAP_HEIGHT / viewHeight;
    const wide = Math.min(tall, MAP_WIDTH / (end - start));
    return { start, tall, wide, viewWidth, width: (end - start) * wide };
  });
  const [hovered, setHovered] = createSignal(false);
  // Whether every tile is in the view, as far as a pixel's rounding.
  const fits = () => {
    const view = outputSize(output);
    return (
      !!view &&
      tiles().every(
        (tile) => tile.x >= -0.5 && tile.x + tile.w <= view.width + 0.5
          && tile.y >= -0.5 && tile.y + tile.h <= view.height + 0.5,
      )
    );
  };
  let scrolled = 0;
  return (
    <Show when={shape() && (!fits() || hovered())}>
      {/* Gone, it doesn't keep the pointer it had, which it won't hear leave. */}
      <WhenGone run={() => setHovered(false)} />
      {/* What takes the pointer: the island's whole height over the pill. */}
      <box
        style={{
          height: ISLAND, flexDirection: "row", alignItems: "center",
          cursor: "pointer",
        }}
        onHover={({ inside }) => setHovered(inside)}
        onScroll={({ dx, dy }) => {
          scrolled += dy || dx;
          if (Math.abs(scrolled) < SCROLL_STEP) return;
          const next = beside(tiles(), Math.sign(scrolled));
          if (next) action("focus-window", [], { window: next.id });
          scrolled = 0;
        }}
        onClick={(event) => {
          // Where the click is on the map, as a point on the workspace.
          const pill = (event.frame.width - shape()!.width) / 2;
          const map = (ISLAND - MAP_HEIGHT) / 2;
          const x = (event.offsetX - pill) / shape()!.wide + shape()!.start;
          const y = (event.offsetY - map) / shape()!.tall;
          const tile = nearest(tiles(), x, y);
          if (tile) action("focus-window", [], { window: tile.id });
        }}
      >
        <box
          style={{
            height: PILL, borderRadius: PILL / 2, padding: [0, PILL_ROOM],
            flexDirection: "row", alignItems: "center",
            background: hovered() ? "fg/0.12" : "fg/0.06",
          }}
        >
          <box
            style={{
              height: MAP_HEIGHT, width: shape()!.width, borderRadius: 4, overflow: "hidden",
            }}
          >
            <box
              style={{
                position: "absolute", top: 0, height: MAP_HEIGHT, borderRadius: 4,
                background: "fg/0.16",
                left: -shape()!.start * shape()!.wide, width: shape()!.viewWidth * shape()!.wide,
              }}
            />
            <For each={tiles()}>
              {(tile: any) => {
                const top = () => Math.min(Math.max(tile.y * shape()!.tall, 0), MAP_HEIGHT - 2);
                // What's off the view is fainter than what's on it.
                const inView = () => tile.x + tile.w > 0 && tile.x < shape()!.viewWidth;
                return (
                  <box
                    style={{
                      position: "absolute", borderRadius: 2,
                      left: (tile.x - shape()!.start) * shape()!.wide + 1,
                      top: top() + 1,
                      width: Math.max(tile.w * shape()!.wide - 2, 2),
                      height: Math.max(Math.min(tile.h * shape()!.tall, MAP_HEIGHT - top()) - 2, 2),
                      background: tile.active ? "accent" : inView() ? "fg/0.55" : "fg/0.25",
                    }}
                  />
                );
              }}
            </For>
          </box>
        </box>
      </box>
    </Show>
  );
}
