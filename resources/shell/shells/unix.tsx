// bento's own shell: three islands of glass along the top of each output. The left one shows the
// workspaces, the minimap and the loadouts' pill, and opens into the loadouts, the middle one the clock, which opens into the calendar, and the
// right one the status, which opens into the control center, with notifications under it, and
// into what's using the screen, the microphone and the camera, while something is. While a window
// is fullscreen on their output the islands leave the screen, and the pointer at the top edge
// brings them back. The launcher, the on-screen indicators and the workspace editor come and go on
// the focused output, and so does the password prompt, over everything.

import {
  Surface, after, bentoStyle, focusedOutput, fullscreen, outputs, useOutput,
} from "bento";
import { createSignal, For } from "solid-js";
import { DEPTH, Divided, ISLAND, Island, popup } from "bento:modules/ui";
import { Minimap, Workspaces } from "bento:modules/workspaces";
import { LoadoutPill, LoadoutsPanel } from "bento:modules/loadouts";
import { ClockIsland } from "bento:modules/clock";
import { StatusIsland } from "bento:modules/control-center";
import { Toasts } from "bento:modules/notifications";
import { Launcher } from "bento:modules/launcher";
import { VolumeIndicator } from "bento:modules/sound";
import { BrightnessIndicator } from "bento:modules/brightness";
import { KeyboardBacklightIndicator, LockKeysIndicator } from "bento:modules/keyboard";
import { TouchpadIndicator } from "bento:modules/touchpad";
import { PrivacyNotice } from "bento:modules/privacy";
import { WorkspaceEditor } from "bento:modules/workspace-editor";
import { PasswordPrompt } from "bento:modules/password-prompt";

// How near the top edge the pointer brings the islands back over a fullscreen window, and how
// long after it leaves them they go again, in milliseconds.
const EDGE = 2;
const LINGER = 400;

export default function Unix() {
  return (
    <>
      {/* Each output's own, so that what's open in its islands is its own to close: a press in
          one output's islands is outside the other's. */}
      <For each={outputs()}>
        {(output) => (
          <Surface
            output={output}
            anchor={["top", "left", "right"]}
            layer="overlay"
            z={DEPTH.shell}
            reserve={bentoStyle().gaps + ISLAND}
            onEscape={() => popup.close()}
            onOutside={() => busy(output) && popup.close()}
            // As far from the bottom as from the top, as an island opens down into a panel.
            style={{ flexDirection: "column", marginBottom: bentoStyle().gaps }}
          >
            <Bar />
          </Surface>
        )}
      </For>
      <Launcher />
      <VolumeIndicator />
      <BrightnessIndicator />
      <KeyboardBacklightIndicator />
      <LockKeysIndicator />
      <TouchpadIndicator />
      <PrivacyNotice />
      <WorkspaceEditor />
      <PasswordPrompt />
    </>
  );
}

/** Whether an island of `output` is open into something. */
function busy(output: string) {
  const open = popup.current();
  if (!open) return false;
  const [kind, on] = open.split(":");
  return ["calendar", "control", "clipboard", "loadouts", "privacy"].includes(kind) && on === output;
}

function Bar() {
  const output = useOutput();
  const loadouts = `loadouts:${output}`;
  popup.shownHere(loadouts);
  const gaps = () => bentoStyle().gaps;
  const [statusNode, setStatusNode] = createSignal<any>(null);
  const [toasts, setToasts] = createSignal(0);
  // Whether the pointer is at the islands, which keeps them over a fullscreen window.
  const [near, setNear] = createSignal(false);
  let leaving: (() => void) | null = null;
  // Gone, they're left out, so nothing is drawn over the window and it goes straight to the
  // display.
  const [gone, setGone] = createSignal(false);
  // The control center lists the notifications itself, so their toasts make way for it.
  const listing = () => popup.is(`control:${output}`);
  const away = () => fullscreen(output) && !near() && !busy(output) && toasts() === 0;
  return (
    <box style={{ flexDirection: "column" }}>
      {/* Where the pointer keeps the islands on screen over a fullscreen window: they go a
          moment after it leaves, so that brushing past the edge doesn't send them back and
          forth. */}
      <box
        style={{
          position: "absolute", top: 0, left: 0, right: 0, animate: false,
          height: away() ? EDGE : gaps() + ISLAND + gaps(),
        }}
        onNear={({ inside }) => {
          leaving?.();
          leaving = null;
          if (inside) setNear(true);
          else leaving = after(LINGER, () => setNear(false));
        }}
      />
      <box
        style={{
          flexDirection: "row", alignItems: "start", padding: [gaps(), gaps(), 0, gaps()],
          // They slide up off the screen and are left out there, and slide back from there.
          translate: [0, away() ? -(ISLAND + gaps()) : 0],
          visibility: away() && gone() ? "hidden" : "visible",
        }}
        onRest={() => setGone(away())}
      >
        <box style={{ flexDirection: "row", flexGrow: 1, width: 0, justifyContent: "start" }}>
          <Island
            padding={[0, 5]}
            keyboard
            open={popup.is(loadouts) ? "loadouts" : null}
            panels={{
              loadouts: () => <LoadoutsPanel output={output} onLoaded={() => popup.close()} />,
            }}
          >
            {/* Its row gives way to the loadouts as it opens into them. */}
            <box
              style={{
                flexDirection: "row", alignItems: "center", gap: 8,
                opacity: popup.is(loadouts) ? 0 : 1, blur: popup.is(loadouts) ? 4 : 0,
              }}
            >
              <Divided
                style={{ margin: [0, -4] }}
                groups={[
                  () => <><Workspaces /><Minimap /></>,
                  () => (
                    <LoadoutPill
                      output={output}
                      open={popup.is(loadouts)}
                      onOpen={() => popup.toggle(loadouts)}
                    />
                  ),
                ]}
              />
            </box>
          </Island>
        </box>
        <ClockIsland />
        <box style={{ flexDirection: "row", flexGrow: 1, width: 0, justifyContent: "end" }}>
          <StatusIsland
            ref={setStatusNode}
          />
        </box>
      </box>
      {/* Notifications come out under the status island of the focused output. */}
      <Toasts
        output={output}
        from={statusNode()}
        held={listing() || focusedOutput() !== output}
        onCount={setToasts}
        onMore={() => popup.open(`control:${output}`)}
      />
    </box>
  );
}
