// The control center, laid out like a phone's quick settings:
//
// - along the top, the battery, and buttons for a screenshot, a screen recording, the settings
//   and the power menu;
// - the volume, the brightness of the output's own display, and the keyboard's backlight;
// - tiles, two to a row, that switch Wi-Fi, Bluetooth, Do Not Disturb, the dark style, the power
//   mode, the microphone and the touchpad, each only when there's something behind it;
// - what's playing;
// - the notifications.
//
// What has more to it than a switch opens a page of its own in it, with a way back. The status
// island holds the status icons and opens into it, into the clipboard's history, and into what's
// using the screen, the microphone and the camera.

import {
  action, after, command, config, data, focusedOutput, nearestOutput, onAction, touchpad,
  useModule, useOutput, type JSX, type Meta,
} from "bento";
import { createEffect, createSignal, For, Match, Show, Switch } from "solid-js";
import {
  ACTIVE, Button, Divided, Heading, ICON_ROOM, Island, Note, Toggle, popup,
} from "bento:modules/ui";
import { Tray } from "bento:modules/tray";
import { ClipboardHistory } from "bento:modules/clipboard";
import { NotificationCard, notifications } from "bento:modules/notifications";
import {
  OutputSwitcher, SoundPage, VolumeSlider, activeDevice, devices, micIcon, soundBack, soundTitle,
  toggleMute, volumeIcon,
} from "bento:modules/sound";
import { WifiPage, networkIcon, setWifi, wifiState } from "bento:modules/network";
import { BluetoothPage, bluetoothState, setBluetooth } from "bento:modules/bluetooth";
import { PowerPage, ProfilePage, battery, profileState } from "bento:modules/power";
import { BrightnessSlider, DisplaysPage, displayOf } from "bento:modules/brightness";
import { KeyboardBacklightSlider, keyboardBacklight } from "bento:modules/keyboard";
import { switchTouchpad, touchpadState } from "bento:modules/touchpad";
import { MediaCard } from "bento:modules/media";
import { PrivacyButton, PrivacyPanel, closeWhenIdle, uses } from "bento:modules/privacy";

const WIDTH = 360;
const GAP = 8;
// A tile is half a row.
const TILE = (WIDTH - GAP) / 2;
// A slider beside its arrow.
const SLIDER = WIDTH - 32 - GAP;
// How many notifications show before "Show More", and the most listed.
const NOTES = 3;
const MOST_NOTES = 20;

/** Takes a screenshot or starts or stops recording the screen with what's set on System in bento
 * Settings, once the control center is out of the picture. */
function capture(which: "screenshot" | "toggle-screen-recording") {
  popup.close();
  after(350, () => action(which));
}

/** A round button with an icon. */
const Round = (props: { icon: string; onClick: () => void }) => (
  <Button
    icon={props.icon}
    onClick={props.onClick}
    style={{ width: 38, height: 38, borderRadius: 19, background: "fg/0.08" }}
  />
);

/** The arrow that opens a page. */
const More = (props: { onClick: () => void; size?: number }) => (
  <Button
    icon="go-next-symbolic"
    onClick={props.onClick}
    style={{ width: props.size ?? 32, height: props.size ?? 28, borderRadius: (props.size ?? 28) / 2 }}
  />
);

interface TileState {
  there: boolean;
  active: boolean;
  icon?: string;
  subtitle: string;
}

interface TileSpec {
  icon: string;
  title: string;
  onClick?: () => void;
  /** Opens what's behind it: its arrow, or without `onClick` the whole tile. */
  onMore?: () => void;
  state: () => TileState;
}

/** A tile: an icon, a title and a word on how it is. */
function Tile(props: { spec: TileSpec }) {
  const state = () => props.spec.state();
  const ink = () => (state().active ? "#ffffff" : "fg");
  return (
    <box
      style={{
        flexDirection: "row", width: TILE, height: 60, borderRadius: 18, padding: [0, 8, 0, 14],
        gap: 12, alignItems: "center", flexShrink: 0, cursor: "pointer",
        background: state().active ? ACTIVE : "fg/0.1",
        ":hover": state().active ? undefined : { background: "fg/0.14" },
        color: ink(),
      }}
      onClick={() => (props.spec.onClick ?? props.spec.onMore)?.()}
    >
      <image icon={state().icon ?? props.spec.icon} size={20} />
      <box style={{ flexDirection: "column", flexGrow: 1, flexShrink: 1, minWidth: 0 }}>
        <text style={{ fontWeight: 700, fontSize: 14, lineClamp: 1 }}>{props.spec.title}</text>
        <text
          style={{ fontSize: 12, lineClamp: 1, color: state().active ? "#ffffff" : "fg/0.7" }}
        >
          {state().subtitle}
        </text>
      </box>
      <Show when={props.spec.onClick && props.spec.onMore}>
        <More onClick={props.spec.onMore!} size={30} />
      </Show>
    </box>
  );
}

type Page = "sound" | "wifi" | "bluetooth" | "profile" | "power" | "displays";

const PAGES: Record<Page, string> = {
  sound: "Sound",
  wifi: "Wi-Fi",
  bluetooth: "Bluetooth",
  profile: "Power Mode",
  power: "Power",
  displays: "Displays",
};

/** The notifications, the newest few, and the rest behind "Show More", with a way to clear them
 * all. While it shows, they're looked at as they come. `onUsed` hears one's action done. */
export function NotificationCenter(props: { onUsed?: () => void }) {
  const [allNotes, setAllNotes] = createSignal(false);
  notifications.looked();
  createEffect(notifications.unseen, (unseen) => {
    if (unseen) notifications.looked();
  });
  const kept = () => notifications.kept().slice(0, MOST_NOTES);
  const shownNotes = () => (allNotes() ? kept() : kept().slice(0, NOTES));
  return (
    <box style={{ flexDirection: "column", gap: GAP }}>
      <box style={{ flexDirection: "row", alignItems: "center", gap: GAP, height: 26 }}>
        <box style={{ flexGrow: 1 }}>
          <Heading>Notifications</Heading>
        </box>
        <Show when={kept().length > 0}>
          <Button
            label="Clear All"
            style={{ height: 26, background: "fg/0.08" }}
            onClick={() => notifications.dismissAll()}
          />
        </Show>
      </box>
      {/* Scrolls where the panel would go past the output's edge. */}
      <box style={{ flexDirection: "column", gap: 6, overflow: "auto" }}>
        <For each={shownNotes()} fallback={<Note>No Notifications</Note>}>
          {(n) => <NotificationCard notification={n} onUsed={props.onUsed} />}
        </For>
      </box>
      <Show when={kept().length > shownNotes().length}>
        <Button
          label={`Show ${kept().length - shownNotes().length} More`}
          style={{ height: 30, background: "fg/0.08" }}
          onClick={() => setAllNotes(true)}
        />
      </Show>
    </box>
  );
}

/** Quick settings for output `output`: along the top, the battery, and buttons for a
 * screenshot, a screen recording, the settings and the power menu; the volume, the output's
 * brightness and the keyboard's backlight; the tiles; and what's playing, then what it holds. What has more to it opens a
 * page in its place. `onClose` closes what it's in. */
export function QuickSettings(props: { output: string; onClose: () => void; children?: JSX.Element }) {
  const [page, setPage] = createSignal<Page | null>(null);
  // A monitor's own buttons change its brightness too.
  command("brightness-refresh", {});
  // Something else can have changed the keyboard's backlight, or a keyboard been plugged in.
  command("keyboard-backlight-refresh", {});

  const TILES: TileSpec[] = [
    {
      icon: "network-wireless-symbolic", title: "Wi-Fi",
      onClick: () => setWifi(!data("wifi")?.enabled),
      onMore: () => setPage("wifi"),
      state: wifiState,
    },
    {
      icon: "bluetooth-symbolic", title: "Bluetooth",
      onClick: () => setBluetooth(!data("bluetooth")?.powered),
      onMore: () => setPage("bluetooth"),
      state: bluetoothState,
    },
    {
      icon: "notifications-disabled-symbolic", title: "Do Not Disturb",
      onClick: () => notifications.setDoNotDisturb(!notifications.doNotDisturb()),
      state: () => ({
        there: true,
        active: notifications.doNotDisturb(),
        subtitle: notifications.doNotDisturb() ? "On" : "Off",
      }),
    },
    {
      icon: "weather-clear-night-symbolic", title: "Dark Style",
      onClick: () => command("theme", { dark: !data("theme")?.dark }),
      state: () => ({
        there: Boolean(data("theme")),
        active: Boolean(data("theme")?.dark),
        subtitle: data("theme")?.dark ? "On" : "Off",
      }),
    },
    {
      icon: "power-profile-balanced-symbolic", title: "Power Mode",
      onMore: () => setPage("profile"),
      state: profileState,
    },
    {
      icon: "microphone-sensitivity-high-symbolic", title: "Microphone",
      onClick: () => toggleMute("inputs"),
      // The microphone's devices and level are on the sound page, behind the volume.
      state: () => {
        const mic = activeDevice("inputs");
        return {
          there: devices().inputs.length > 0,
          active: mic ? !mic.muted : false,
          icon: micIcon(mic ?? { muted: true }),
          subtitle: !mic ? "None" : mic.muted ? "Muted" : mic.label,
        };
      },
    },
    {
      icon: "input-touchpad-symbolic", title: "Touchpad",
      onClick: () => {
        // The settings app opens in front, for one that's off there.
        if (touchpad()?.offInConfig) props.onClose();
        switchTouchpad();
      },
      state: touchpadState,
    },
  ];
  // The tiles there's something behind, two to a row.
  const rows = () => {
    const shown = TILES.filter((tile) => tile.state().there);
    const out: (TileSpec | null)[][] = [];
    for (let i = 0; i < shown.length; i += 2) out.push([shown[i], shown[i + 1] ?? null]);
    return out;
  };

  const display = () => displayOf(props.output);

  const main = () => (
    <box style={{ flexDirection: "column", gap: 14 }} enter={{ opacity: 0, blur: 6 }}>
      <box style={{ flexDirection: "row", alignItems: "center", gap: GAP }}>
        <box style={{ flexGrow: 1, flexDirection: "row", alignItems: "center", gap: 6 }}>
          <Show when={battery()}>
            <image icon={battery()!.icon} style={{ color: "fg/0.7" }} />
            <text style={{ color: "fg/0.7", fontWeight: 600, fontVariantNumeric: "tabular-nums" }}>
              {battery()!.words}
            </text>
          </Show>
        </box>
        <Round icon="camera-photo-symbolic" onClick={() => capture("screenshot")} />
        <Round icon="media-record-symbolic" onClick={() => capture("toggle-screen-recording")} />
        <Round
          icon="emblem-system-symbolic"
          onClick={() => {
            popup.close();
            action("spawn", ["bento-settings"]);
          }}
        />
        <Round icon="system-shutdown-symbolic" onClick={() => setPage("power")} />
      </box>
      <box style={{ flexDirection: "column", gap: GAP }}>
        <box style={{ flexDirection: "row", alignItems: "center", gap: GAP }}>
          <VolumeSlider width={SLIDER} />
          <More onClick={() => setPage("sound")} />
        </box>
        <Show when={display()}>
          <box style={{ flexDirection: "row", alignItems: "center", gap: GAP }}>
            <BrightnessSlider display={display()!} width={SLIDER} />
            <More onClick={() => setPage("displays")} />
          </box>
        </Show>
        <Show when={keyboardBacklight()}>
          <KeyboardBacklightSlider width={SLIDER} />
        </Show>
      </box>
      <box style={{ flexDirection: "column", gap: GAP }}>
        <For each={rows()}>
          {(row) => (
            <box style={{ flexDirection: "row", gap: GAP }}>
              <Tile spec={row[0]!} />
              <Show when={row[1]} fallback={<box style={{ width: TILE }} />}>
                <Tile spec={row[1]!} />
              </Show>
            </box>
          )}
        </For>
      </box>
      <MediaCard />
      {props.children}
    </box>
  );

  const pageBody = (which: Page): JSX.Element => (
    <Switch>
      <Match when={which === "sound"}>
        <SoundPage width={WIDTH} />
      </Match>
      <Match when={which === "wifi"}>
        <WifiPage />
      </Match>
      <Match when={which === "bluetooth"}>
        <BluetoothPage />
      </Match>
      <Match when={which === "profile"}>
        <ProfilePage />
      </Match>
      <Match when={which === "power"}>
        <PowerPage onDone={props.onClose} />
      </Match>
      <Match when={which === "displays"}>
        <DisplaysPage width={WIDTH} />
      </Match>
    </Switch>
  );
  const switchOf = (which: Page) =>
    which === "wifi" ? { on: Boolean(data("wifi")?.enabled), set: setWifi }
    : which === "bluetooth" ? { on: Boolean(data("bluetooth")?.powered), set: setBluetooth }
    : null;

  return (
    <box style={{ flexDirection: "column", width: WIDTH }}>
      <Show when={page()} keyed fallback={main()}>
        {(which: Page) => (
          <box style={{ flexDirection: "column", gap: 10 }} enter={{ opacity: 0, blur: 6 }}>
            <box style={{ flexDirection: "row", alignItems: "center", gap: GAP }}>
              <Button
                icon="go-previous-symbolic"
                style={{ width: 32, height: 32, borderRadius: 16 }}
                // The sound page steps back through its own pages first.
                onClick={() => (which === "sound" && soundBack()) || setPage(null)}
              />
              <box style={{ flexGrow: 1 }}>
                <text style={{ fontWeight: 700, fontSize: 16 }}>
                  {(which === "sound" && soundTitle()) || PAGES[which]}
                </text>
              </box>
              <Show when={switchOf(which)}>
                <Toggle on={switchOf(which)!.on} onChange={(on) => switchOf(which)!.set(on)} />
              </Show>
            </box>
            {pageBody(which)}
          </box>
        )}
      </Show>
    </box>
  );
}

/** The control center of bento's own shell: quick settings, with the notifications under
 * them. */
export function ControlCenter(props: { output: string; onClose: () => void }) {
  return (
    <QuickSettings output={props.output} onClose={props.onClose}>
      <NotificationCenter onUsed={props.onClose} />
    </QuickSettings>
  );
}

export const meta = {
  actions: {
    "toggle-clipboard": {
      description: "Show or hide the clipboard's history.",
      bind: "Mod+V",
    },
  },
} satisfies Meta;

useModule(import.meta, meta);

// The clipboard's bind opens the history on the current output, or on the nearest that has
// somewhere to open it from: the status island can be on some outputs only, or on none, and then
// the bind does nothing.
onAction("toggle-clipboard", ({ output }) => {
  const where = nearestOutput(output ?? focusedOutput(), popup.places("clipboard"));
  if (where) popup.toggle(`clipboard:${where}`);
});

/** The status island of the output it's on: the light of what's in use, the tray, the sound output
 * switcher and the clipboard's button, and the status icons, which open the control center. */
export function StatusIsland(props: { ref?: (node: any) => void }) {
  const output = useOutput();
  const control = `control:${output}`;
  const clipboard = `clipboard:${output}`;
  popup.shownHere(control);
  popup.shownHere(clipboard);
  const privacy = `privacy:${output}`;
  popup.shownHere(privacy);
  closeWhenIdle(privacy);
  const open = () =>
    popup.is(control) ? "control"
    : popup.is(clipboard) ? "clipboard"
    : popup.is(privacy) ? "privacy"
    : null;
  // The island's own row gives way to whatever it opens into.
  const away = () => open() !== null;
  const fade = () => ({ opacity: away() ? 0 : 1, blur: away() ? 4 : 0 });
  const out = () => activeDevice("outputs");
  return (
    <Island
      ref={props.ref}
      hold="end"
      gap={8}
      // The light's round ends are as far from the island's as they're from its top.
      padding={[0, 14 - ICON_ROOM, 0, uses().length > 0 ? 4 : 6]}
      keyboard
      open={open()}
      style={{ cursor: "pointer" }}
      onClick={() => popup.toggle(control)}
      panels={{
        control: () => <ControlCenter output={output} onClose={() => popup.close()} />,
        clipboard: () => <ClipboardHistory onPicked={() => popup.close()} />,
        privacy: () => <PrivacyPanel onClose={() => popup.close()} />,
      }}
    >
      {/* Areas with a line between each: what's in use, while something is, the tray, quick things
          like the sound output switcher and the clipboard, and the status, which opens the
          control center. The first comes and goes at the island's start, so nothing else moves. */}
      <box style={[{ flexDirection: "row", alignItems: "center", gap: 8 }, fade()]}>
        <Divided
          style={{ margin: [0, -4] }}
          groups={[
            () => <PrivacyButton onClick={() => popup.toggle(privacy)} />,
            () => <Tray output={output} side="bottom" />,
            () => (
              <>
                <OutputSwitcher onMore={() => popup.open(control)} />
                <Button icon="edit-paste-symbolic" onClick={() => popup.toggle(clipboard)} />
              </>
            ),
            () => (
              <box style={{ flexDirection: "row", alignItems: "center", gap: 8, padding: [0, ICON_ROOM] }}>
                <Show when={notifications.doNotDisturb()}>
                  <image icon="notifications-disabled-symbolic" />
                </Show>
                <image icon={networkIcon()} />
                <Show when={out()}>
                  <image icon={volumeIcon(out())} />
                </Show>
                <Show when={battery()}>
                  <image icon={battery()!.icon} />
                  <text style={{ fontWeight: 600, fontVariantNumeric: "tabular-nums" }}>
                    {battery()!.percent}
                  </text>
                </Show>
                {/* A dot while there are notifications that haven't been looked at. */}
                <Show when={notifications.unseen() && !away()}>
                  <box style={{ width: 6, height: 6, borderRadius: 3, background: "accent" }} />
                </Show>
              </box>
            ),
          ]}
        />
      </box>
    </Island>
  );
}
