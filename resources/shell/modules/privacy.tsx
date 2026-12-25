// Privacy: what's using the screen, the microphones and the cameras. A button that lights up
// while something is, like a laptop's camera light, the panel it opens, with each app, what it
// uses, since when and what stops it, and a word on it over a fullscreen window, where the button
// can't be seen.

import {
  action, bentoStyle, command, data, focusedOutput, fullscreen, windows, type PrivacyUse,
  type SceneNode,
} from "bento";
import { createEffect, createMemo, createRoot, createSignal, For, Show } from "solid-js";
import { Button, Indicator, Note, indicate, popup } from "bento:modules/ui";
import { appId, appOf } from "bento:modules/apps";
import { clockDate, clockTime } from "bento:modules/clock";

type Kind = PrivacyUse["kind"];

/** The light's colour, apart from the accent, which is what's on. */
const LIGHT = "#e66100d9";
const KINDS: Kind[] = ["screen", "microphone", "camera"];
const ICONS: Record<Kind, string> = {
  screen: "screen-shared-symbolic",
  microphone: "microphone-sensitivity-high-symbolic",
  camera: "camera-web-symbolic",
};
const MUTED = "microphone-sensitivity-muted-symbolic";
const NAMES: Record<Kind, string> = {
  screen: "the Screen", microphone: "the Microphone", camera: "the Camera",
};
const WIDTH = 360;
/** How long the word over a fullscreen window stays, in milliseconds. */
const NOTICE = 3000;

/** Everything in use, in the order it began. */
export const uses = (): PrivacyUse[] => data("privacy")?.uses ?? [];
/** Whether a use hears nothing now, the app or its microphone being muted. */
const silent = (use: PrivacyUse) => use.muted || use.deviceMuted;
const iconOf = (use: PrivacyUse) => (silent(use) ? MUTED : ICONS[use.kind]);

/** The kinds in use, each with whether it's lit: a microphone that's muted isn't. */
const kinds = createRoot(() =>
  createMemo(() =>
    KINDS.flatMap((kind) => {
      const of = uses().filter((use) => use.kind === kind);
      return of.length > 0 ? [{ kind, lit: of.some((use) => !silent(use)) }] : [];
    })));

/** The button that's there while something is in use, with an icon for each: the screen, the
 * microphone and the camera. It's lit, but for while all there is is a muted microphone. Nothing,
 * while nothing is in use. `radius` is its corners'. */
export function PrivacyButton(props: {
  ref?: (node: SceneNode) => void;
  onClick: () => void;
  radius?: number;
}) {
  const lit = () => kinds().some((one) => one.lit);
  return (
    <Show when={kinds().length > 0}>
      <box
        ref={(node: SceneNode) => props.ref?.(node)}
        style={{
          flexDirection: "row", alignItems: "center", gap: 8, height: 28, padding: [0, 10],
          borderRadius: props.radius ?? 14, flexShrink: 0, cursor: "pointer",
          background: lit() ? LIGHT : undefined, color: lit() ? "#ffffff" : "fg",
          ":hover": { background: lit() ? "#e66100" : "fg/0.12" },
        }}
        onClick={props.onClick}
        enter={{ opacity: 0 }}
        exit={{ opacity: 0 }}
      >
        <For each={kinds()} keyed={(one) => one.kind}>
          {(one) => (
            <image
              icon={one().lit ? ICONS[one().kind] : MUTED}
              style={{ opacity: one().lit || !lit() ? 1 : 0.6 }}
              enter={{ opacity: 0 }}
              exit={{ opacity: 0 }}
            />
          )}
        </For>
      </box>
    </Show>
  );
}

/** What tells an app from the others: a program that isn't an app goes by its process. */
const appKey = (use: PrivacyUse) => use.app.id ?? `${use.app.name}:${use.app.pid}`;

function targetName({ target }: PrivacyUse) {
  if (target.type === "monitor") {
    return target.detail ? `${target.name} · ${target.detail}` : target.name ?? "A monitor";
  }
  if (target.type === "window") {
    if (target.name) return `Window “${target.name}”`;
    return target.detail ? `A ${target.detail} window` : "A window";
  }
  return target.name ?? "";
}

/** When it was, in seconds since 1970, with the day unless it's today. */
function when(seconds: number) {
  const at = new Date(seconds * 1000);
  const today = new Date().toDateString() === at.toDateString();
  return today ? clockTime(at) : `${clockDate(at)}, ${clockTime(at)}`;
}

function sinceWhen(use: PrivacyUse) {
  if (use.muted) return `Muted since ${when(use.mutedSince ?? use.since)}`;
  if (use.deviceMuted) return `Since ${when(use.since)} · Microphone muted`;
  return `Since ${when(use.since)}`;
}

/** What's in use, a card for each app, with a line for each thing it uses and what stops it.
 * Where only ending the app does, it asks first. `onClose` closes what it's in. */
export function PrivacyPanel(props: { onClose: () => void }) {
  const apps = createMemo(() => [...new Set(uses().map(appKey))]);
  // The use whose app is asked about ending, and those whose app has been told to.
  const [asking, setAsking] = createSignal<string | null>(null);
  const [ending, setEnding] = createSignal<string[]>([]);
  return (
    <box style={{ flexDirection: "column", gap: 10, width: WIDTH }}>
      <box style={{ flexDirection: "row", alignItems: "center", height: 28 }}>
        <box style={{ flexGrow: 1 }}>
          <text style={{ fontSize: 16, fontWeight: 700 }}>In Use</text>
        </box>
        <Button
          icon="emblem-system-symbolic"
          style={{ width: 28, background: "fg/0.08" }}
          onClick={() => {
            props.onClose();
            action("spawn", ["bento-settings", "privacy"]);
          }}
        />
      </box>
      {/* Scrolls where the panel would go past the output's edge. */}
      <box style={{ flexDirection: "column", gap: 8, overflow: "auto" }}>
        <For each={apps()} fallback={<Note>Nothing is in use</Note>}>
          {(key) => (
            <AppCard
              of={() => uses().filter((use) => appKey(use) === key)}
              asking={asking()}
              ending={ending()}
              onAsk={setAsking}
              onEnd={(use) => {
                setAsking(null);
                setEnding((ids) => [...ids, use.id]);
                command("privacy-stop", { id: use.id, force: use.refused });
              }}
            />
          )}
        </For>
      </box>
    </box>
  );
}

function AppCard(props: {
  of: () => PrivacyUse[];
  asking: string | null;
  ending: string[];
  onAsk: (id: string | null) => void;
  onEnd: (use: PrivacyUse) => void;
}) {
  const app = () => props.of()[0]?.app;
  const asked = () => props.of().find((use) => use.id === props.asking);
  return (
    <Show when={app()}>
      <box
        style={{
          flexDirection: "column", borderRadius: 14, padding: [4, 0, 8, 0], background: "fg/0.06",
        }}
        enter={{ opacity: 0 }}
        exit={{ opacity: 0 }}
      >
        <box style={{ flexDirection: "row", alignItems: "center", gap: 10, padding: [6, 10] }}>
          <image icon={app()!.icon ?? "application-x-executable"} size={20} />
          <box style={{ flexDirection: "column", flexGrow: 1, flexShrink: 1, minWidth: 0 }}>
            <text style={{ fontWeight: 700, lineClamp: 1 }}>{app()!.name}</text>
            <Show when={!app()!.id && app()!.pid !== null}>
              <text style={{ fontSize: 11, color: "fg/0.55" }}>{`Process ${app()!.pid}`}</text>
            </Show>
          </box>
        </box>
        <For each={props.of()} keyed={(use) => use.id}>
          {(use) => (
            <Line
              use={use()}
              asking={props.asking === use().id}
              // One that didn't quit can be asked about again.
              ending={props.ending.includes(use().id) && !use().refused}
              onAsk={() => props.onAsk(use().id)}
            />
          )}
        </For>
        <Show when={asked()}>
          <Ending use={asked()!} onCancel={() => props.onAsk(null)} onEnd={() => props.onEnd(asked()!)} />
        </Show>
      </box>
    </Show>
  );
}

/** One thing an app uses, and what stops it. */
function Line(props: { use: PrivacyUse; asking: boolean; ending: boolean; onAsk: () => void }) {
  const stop = () => {
    const { use } = props;
    if (use.stop === "stop") return { label: "Stop", run: () => command("privacy-stop", { id: use.id }) };
    if (use.stop === "mute") {
      return use.muted
        ? { label: "Unmute", run: () => command("privacy-unmute", { id: use.id }) }
        : { label: "Mute", run: () => command("privacy-stop", { id: use.id }) };
    }
    if (use.stop !== "end" || props.asking || props.ending) return null;
    const what = use.refused ? "Force End" : use.app.id ? "End App" : "End Process";
    return { label: `${what}…`, danger: true, run: props.onAsk };
  };
  return (
    <box
      style={{ flexDirection: "row", alignItems: "center", gap: 12, minHeight: 40, padding: [0, 10, 0, 14] }}
      enter={{ opacity: 0 }}
      exit={{ opacity: 0 }}
    >
      <image icon={iconOf(props.use)} />
      <box style={{ flexDirection: "column", flexGrow: 1, flexShrink: 1, minWidth: 0 }}>
        <text style={{ fontSize: 13, lineClamp: 1 }}>{targetName(props.use)}</text>
        <text
          style={{
            fontSize: 11, lineClamp: 1, color: "fg/0.55", fontVariantNumeric: "tabular-nums",
          }}
        >
          {props.ending ? "Asked to quit" : sinceWhen(props.use)}
        </text>
      </box>
      <Show when={stop()}>
        <Button
          label={stop()!.label}
          style={[{ height: 26, background: "fg/0.08" }, stop()!.danger && danger()]}
          onClick={() => stop()!.run()}
        />
      </Show>
    </box>
  );
}

/** What can't be taken back, as red as reads on the glass, dark or light. */
const danger = () => ({
  background: "#ff5a5024" as const,
  color: bentoStyle().dark ? ("#ff8a80" as const) : ("#c01c28" as const),
  ":hover": { background: "#ff5a5040" as const },
});

/** Asks whether to end a use's app, saying what goes with it. */
function Ending(props: { use: PrivacyUse; onCancel: () => void; onEnd: () => void }) {
  const open = () => windows().filter((win) => {
    const app = appOf(win);
    return app !== undefined && appId(app) === props.use.app.id;
  }).length;
  const why = () => {
    const { use } = props;
    if (use.refused) return "It was asked to quit and hasn't. By force, what it hasn't saved is lost.";
    const only = use.kind === "camera"
      ? "It has the camera open itself, so only ending it lets go."
      : "There's no other way to keep it from the screen.";
    const lost = open() === 0 ? "It's asked to quit, so it can finish what it's writing."
      : `Its ${open() === 1 ? "window closes" : `${open()} windows close`}, and what isn't saved is lost.`;
    return `${only} ${lost}`;
  };
  const wide = { flexGrow: 1, flexBasis: 0, height: 32, borderRadius: 10 };
  return (
    <box
      style={{
        flexDirection: "column", gap: 4, margin: [6, 10, 2, 10], padding: 12, borderRadius: 10,
        background: "fg/0.06",
      }}
      enter={{ opacity: 0 }}
    >
      <text style={{ fontWeight: 700 }}>
        {props.use.refused ? `Force ${props.use.app.name} to End?` : `End ${props.use.app.name}?`}
      </text>
      <text style={{ fontSize: 12, color: "fg/0.65" }}>{why()}</text>
      <box style={{ flexDirection: "row", gap: 8, marginTop: 8 }}>
        <Button label="Cancel" style={[wide, { background: "fg/0.08" }]} onClick={props.onCancel} />
        <Button
          label={props.use.refused ? "Force End" : props.use.app.id ? "End App" : "End Process"}
          style={[wide, danger()]}
          onClick={props.onEnd}
        />
      </box>
    </box>
  );
}

/** Closes the panel `key` once nothing is in use, as its button goes then. */
export function closeWhenIdle(key: string) {
  createEffect(
    () => uses().length === 0,
    (idle) => {
      if (idle) popup.close(key);
    },
  );
}

/** Says what began to be used, for a moment, while a fullscreen window on the focused output
 * hides the button. */
export function PrivacyNotice() {
  const [said, setSaid] = createSignal<{ icon: string; text: string } | null>(null);
  createEffect(
    () => (data("privacy") ? uses().map((use) => use.id) : null),
    (now, before) => {
      // What there is at first didn't just begin.
      if (!now || !before) return;
      const begun = uses().filter((use) => !before.includes(use.id) && !silent(use));
      const output = focusedOutput();
      if (begun.length === 0 || !output || !fullscreen(output)) return;
      const { app } = begun[0]!;
      const names = begun
        .filter((use) => appKey(use) === appKey(begun[0]!))
        .map((use) => NAMES[use.kind]);
      const what = [...new Set(names)].join(" and ");
      setSaid({ icon: ICONS[begun[0]!.kind], text: `${app.name} Is Using ${what}` });
      indicate("privacy", NOTICE);
    },
  );
  return (
    <Indicator name="privacy">
      <box
        style={{
          width: 28, height: 28, borderRadius: 14, alignItems: "center", justifyContent: "center",
          flexShrink: 0, background: LIGHT, color: "#ffffff",
        }}
      >
        <image icon={said()?.icon ?? ICONS.screen} />
      </box>
      <text style={{ fontWeight: 600 }}>{said()?.text ?? ""}</text>
    </Indicator>
  );
}
