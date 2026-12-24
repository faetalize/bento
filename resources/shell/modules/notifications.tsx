// Notifications: the ones that came, newest first, kept until they're dismissed or their app
// closes them, Do Not Disturb, and the sounds they come with; cards to list them, and toasts that
// show them as they come.
// A transient one, like a change of sound output, is only a toast.

import {
  Surface, after, command, now, onData, settling, stored, useModule, type Meta,
} from "bento";
import { createEffect, createSignal, For, onCleanup, Show } from "solid-js";
import { Button, DEPTH, ISLAND, grows, growsWith, plain } from "bento:modules/ui";

export interface Notification {
  id: number;
  app: string;
  appIcon: string | null;
  summary: string;
  body: string;
  actions: [string, string][];
  urgency: 0 | 1 | 2;
  timeout: number;
  image: string | null;
  transient: boolean;
  /** When it came, in milliseconds. */
  at: number;
}

export const meta = {
  settings: {
    "play-sounds": {
      type: "boolean",
      default: true,
      description:
        "Critical notifications sound more urgent, and play even with Do Not Disturb on.",
      page: "notifications",
      group: "Sound",
    },
  },
} satisfies Meta;

const { settings } = useModule(import.meta, meta);

const [all, setAll] = createSignal<Notification[]>([]);
const [quiet, setQuiet] = stored("doNotDisturb", false);
// Whether one came since the list was last looked at.
const [unseen, setUnseen] = createSignal(false);
// What hears each notification come, as it comes, for toasts.
const comers = new Set<(notification: Notification) => void>();
const goers = new Set<(id: number) => void>();

/** Whether Do Not Disturb keeps a notification from the user until they look: all but critical
 * ones, which show and sound all the same. */
const quieted = (notification: Notification) => quiet() && notification.urgency !== 2;

// How long after a notification changed another change to it is silent, in milliseconds. A download
// changes its own many times over to say how far it is, but a chat that puts a new message in the
// place of the last one, a while later, has news.
const SAME_NEWS = 5000;

/** Plays the sound of a notification that came, in place of `before` if it had one. The data
 * program knows which sound, if any. */
function sound(notification: Notification, before?: Notification) {
  if (!settings["play-sounds"] || quieted(notification)) return;
  const worse = notification.urgency === 2 && before?.urgency !== 2;
  if (before && notification.at - before.at < SAME_NEWS && !worse) return;
  command("notification-sound", { id: notification.id });
}

onData("notification", (event: any) => {
  if (event.event === "closed") {
    setAll((list) => list.filter((one) => one.id !== event.id));
    for (const fn of goers) fn(event.id);
    return;
  }
  // One that replaces another takes its place at the top, as it's news again.
  const { event: _event, ...rest } = event;
  const notification = { ...rest, at: Date.now() } as Notification;
  sound(notification, all().find((one) => one.id === event.id));
  setAll((list) => [notification, ...list.filter((one) => one.id !== event.id)]);
  if (!event.transient) setUnseen(true);
  for (const fn of comers) fn(notification);
});

export const notifications = {
  /** The notifications kept, newest first. */
  kept: () => all().filter((notification) => !notification.transient),
  doNotDisturb: quiet,
  setDoNotDisturb: (on: boolean) => setQuiet(Boolean(on)),
  unseen,
  /** Says the list has been looked at. */
  looked: () => setUnseen(false),
  dismiss: (id: number) => command("dismiss", { id }),
  dismissAll: () => {
    for (const notification of notifications.kept()) command("dismiss", { id: notification.id });
  },
  /** Does a notification's action `key`, with an activation token, so that the app may bring
   * its window forward. */
  invoke: (id: number, key: string) => command("invoke", { id, key, token: true }),
  hasDefault: (notification: Notification) =>
    (notification.actions ?? []).some(([key]) => key === "default"),
};

/** How long ago `at` was, shortly. */
export function ago(at: number, time = Date.now()) {
  const minutes = Math.floor((time - at) / 60000);
  if (minutes < 1) return "Now";
  if (minutes < 60) return `${minutes} min`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours} h`;
  return `${Math.floor(hours / 24)} d`;
}

const picture = (n: Notification) => n.image ?? (n.appIcon || "dialog-information-symbolic");
const buttons = (n: Notification) => (n.actions ?? []).filter(([key]) => key !== "default");

/** The button that sends a notification away. */
function Close(props: { notification: Notification; style?: any }) {
  return (
    <Button
      icon="window-close-symbolic"
      size={14}
      style={[{ width: 26, height: 26, borderRadius: 13 }, props.style]}
      onClick={() => notifications.dismiss(props.notification.id)}
    />
  );
}

// How much of a notification shows in a list, expanded to read it in full unless it's very long:
// its title's and its body's characters, and its body's lines. Collapsed, each is a line.
const TITLE = 200;
const BODY = 1000;
const LINES = 20;

/** A notification in a list: its app, when it came, its words and buttons, and a way to send it
 * away. A click does what it's for. Its title and its body are a line each, and one that's cut
 * short has a button to expand it, to read it in full. */
export function NotificationCard(props: { notification: Notification; onUsed?: () => void }) {
  const n = () => props.notification;
  const [open, setOpen] = createSignal(false);
  const title = () => plain(n().summary, TITLE) || n().app || "Notification";
  const body = () => plain(n().body, BODY, open() ? LINES : 1);
  // Whether a line is cut short: collapsed, an unseen copy of each that isn't is taller than it.
  // Expanded, it stays as it was found collapsed. The copies are held in no room, so that a long
  // one doesn't make room for itself in what scrolls.
  const [titleLine, setTitleLine] = createSignal(0);
  const [titleAll, setTitleAll] = createSignal(0);
  const [bodyLine, setBodyLine] = createSignal(0);
  const [bodyAll, setBodyAll] = createSignal(0);
  const cut = () => titleAll() > titleLine() + 0.5 || (body() !== "" && bodyAll() > bodyLine() + 0.5);
  const measured = (set: (height: number) => void) => (rect: { height: number }) => {
    if (!open()) set(rect.height);
  };
  const TITLE_STYLE = { fontWeight: 700 };
  const BODY_STYLE = { fontSize: 13, color: "fg/0.75" };
  const line = (style: object) => (open() ? style : { ...style, lineClamp: 1 });
  const unseen = (style: object) => ({ ...style, flexShrink: 0, visibility: "hidden" });
  const minute = now(60_000);
  return (
    <box
      style={{
        flexDirection: "row", gap: 10, alignItems: "start", padding: [10, 6, 10, 10],
        borderRadius: 16, background: "fg/0.08",
        cursor: notifications.hasDefault(n()) ? "pointer" : undefined,
      }}
      enter={{ opacity: 0 }}
      exit={{ opacity: 0 }}
      onClick={() => {
        if (!notifications.hasDefault(n())) return;
        notifications.invoke(n().id, "default");
        props.onUsed?.();
      }}
    >
      <image icon={picture(n())} size={28} />
      <box style={{ flexDirection: "column", gap: 2, flexGrow: 1, flexShrink: 1, minWidth: 0 }}>
        <Show when={!open()}>
          <box
            style={{
              position: "absolute", top: 0, left: 0, right: 0, height: 0, overflow: "hidden",
              flexDirection: "column",
            }}
          >
            <text style={unseen(TITLE_STYLE)} onLayout={measured(setTitleAll)}>{title()}</text>
            <Show when={body()}>
              <text style={unseen(BODY_STYLE)} onLayout={measured(setBodyAll)}>{body()}</text>
            </Show>
          </box>
        </Show>
        <box style={{ flexDirection: "row", gap: 6 }}>
          <box style={{ flexGrow: 1, flexShrink: 1, minWidth: 0 }}>
            <text style={{ fontSize: 12, color: "fg/0.6", lineClamp: 1 }}>
              {n().app || "Notification"}
            </text>
          </box>
          <text style={{ fontSize: 12, color: "fg/0.6", fontVariantNumeric: "tabular-nums" }}>
            {ago(n().at, minute().getTime())}
          </text>
        </box>
        <text style={line(TITLE_STYLE)} onLayout={measured(setTitleLine)}>
          {title()}
        </text>
        <Show when={body()}>
          <text
            style={line(BODY_STYLE)}
            onLayout={measured(setBodyLine)}
          >
            {body()}
          </text>
        </Show>
        <Show when={buttons(n()).length > 0}>
          <box style={{ flexDirection: "row", gap: 6, paddingTop: 6 }}>
            <For each={buttons(n())}>
              {([key, label]) => (
                <Button
                  label={label}
                  style={{ background: "fg/0.1", flexGrow: 1, flexShrink: 1, minWidth: 0 }}
                  onClick={() => notifications.invoke(n().id, key)}
                />
              )}
            </For>
          </box>
        </Show>
      </box>
      <box style={{ flexDirection: "row" }}>
        <Show when={cut() || open()}>
          <Button
            icon={open() ? "pan-up-symbolic" : "pan-down-symbolic"}
            size={14}
            style={{ width: 26, height: 26, borderRadius: 13 }}
            onClick={() => setOpen(!open())}
          />
        </Show>
        <Close notification={n()} />
      </box>
    </box>
  );
}

// ------------------------------------------------------------------------------------------------
// Toasts.
// ------------------------------------------------------------------------------------------------

const TOAST_WIDTH = 340;
const TOAST_RADIUS = 18;
// How long a toast that doesn't say stays, in milliseconds.
const STAY = 5000;
// How many show at once, the newest; the rest are counted under them. They fit on any output, and
// in the 16 pieces of glass bento draws at a depth, with the bars' own.
const MOST = 4;
// How far toasts are from each other and from what they come out of. Glass closer than 12 melts
// into one piece, and up to 24 its edges swell towards each other, which leaves 14 of this to see.
const APART = 16;
// How far a press moves sideways before it drags a toast, and how far a toast is dragged before
// letting go sends it away.
const SLOP = 8;
const SWIPE = 80;

export interface ToastsProps {
  /** The output they show on. */
  output: string;
  /** What they come out of, like an island: they hang beside it, on its `side`, and come out of
   * it. */
  from?: any;
  /** Which side of what they come out of they hang on: under an island at the top, or over a
   * taskbar at the bottom. Without `from`, the corner of the output they're in. `"bottom"`
   * unless it says. */
  side?: "top" | "bottom";
  /** How far from the output's edges they are, without `from`. */
  margin?: number;
  /** While true, none come, and those showing go, as while a list shows them itself. */
  held?: boolean;
  /** Hears how many there are, as it changes, those only counted too. */
  onCount?: (count: number) => void;
  /** A click on the count of those that don't show, to open what lists them all. */
  onMore?: () => void;
}

/** Notifications as they come, as toasts under what they come out of. A click does what the
 * notification is for, its buttons do its other actions, and the pointer on it keeps it. Its
 * close button sends it away, and so does dragging it to the left or the right. Once
 * its time is up the toast goes, and the notification stays listed, unless it's transient. With
 * Do Not Disturb on, only critical ones show. The newest few show, and the rest are counted under
 * them, each with its time running, and come back if there's room while it does. */
export function Toasts(props: ToastsProps) {
  const [showing, setShowing] = createSignal<Notification[]>([]);
  const timers = new Map<number, () => void>();
  const report = (list: Notification[]) => props.onCount?.(list.length);

  const hide = (id: number) => {
    timers.get(id)?.();
    timers.delete(id);
    setShowing((list) => {
      const next = list.filter((one) => one.id !== id);
      report(next);
      return next;
    });
  };
  const timeUp = (n: Notification, ms: number) =>
    after(ms, () => {
      if (n.transient) command("expire", { id: n.id });
      else hide(n.id);
    });
  const stay = (n: Notification) => (n.timeout > 0 ? n.timeout : STAY);
  // One that's critical stays until it's dealt with, and so does one that says to.
  const stays = (n: Notification) => n.urgency === 2 || n.timeout === 0;

  const come = (n: Notification) => {
    if (props.held) return;
    if (quieted(n)) return;
    timers.get(n.id)?.();
    timers.delete(n.id);
    if (!stays(n)) timers.set(n.id, timeUp(n, stay(n)));
    setShowing((list) => {
      const next = [n, ...list.filter((one) => one.id !== n.id)];
      report(next);
      // One pushed out from under the pointer, which kept it, won't hear the pointer leave.
      for (const one of next.slice(MOST)) {
        if (!stays(one) && !timers.has(one.id)) timers.set(one.id, timeUp(one, stay(one)));
      }
      return next;
    });
  };
  comers.add(come);
  goers.add(hide);
  onCleanup(() => {
    comers.delete(come);
    goers.delete(hide);
  });

  // Over what they come from, they come up out of it; under it, down.
  const side = () => props.side ?? "bottom";
  const up = () => side() === "top";
  const away = () => (up() ? ISLAND + APART : -(ISLAND + APART));

  // Held, the toasts showing go.
  createEffect(
    () => Boolean(props.held),
    (held) => {
      if (held) for (const n of showing()) hide(n.id);
    },
  );

  const Toast = ({ n }: { n: Notification }) => {
    // Where the press that may drag it was, how far it's dragged, and whether it's let go far
    // enough to be on its way out, to that side.
    let pressed: number | null = null;
    const [dragged, setDragged] = createSignal<number | null>(null);
    const [gone, setGone] = createSignal(0);
    let inside = false;
    // A press that went on to drag isn't a click.
    let dropped = false;
    const keep = () => {
      timers.get(n.id)?.();
      timers.delete(n.id);
    };
    // Under the pointer it stays, and while it's dragged; after that its time starts again.
    const wait = () => {
      keep();
      if (!inside && pressed === null && !gone() && !stays(n)) timers.set(n.id, timeUp(n, stay(n)));
    };
    const release = () => {
      if (pressed === null) return;
      pressed = null;
      const far = dragged();
      setDragged(null);
      if (far !== null) {
        dropped = true;
        after(0, () => (dropped = false));
      }
      if (far === null || Math.abs(far) < SWIPE) {
        wait();
        return;
      }
      setGone(Math.sign(far));
      // Out of sight, it's taken away, and the others close up.
      after(settling(), () => {
        hide(n.id);
        notifications.dismiss(n.id);
      });
    };
    const aside = () => (gone() ? gone() * TOAST_WIDTH : dragged() ?? 0);
    return (
      <box
        style={{
          material: "glass", borderRadius: TOAST_RADIUS, width: TOAST_WIDTH, padding: 12,
          overflow: "hidden", cursor: "pointer", flexDirection: "column",
          // It fades the further it's dragged, and is gone a toast's width away.
          translate: [aside(), 0], opacity: 1 - Math.min(1, Math.abs(aside()) / TOAST_WIDTH),
          transition: dragged() !== null ? { translate: 0.04, opacity: 0.04 } : undefined,
        }}
        // It comes out of what it hangs from, whose glass it melts with on the way.
        enter={{ ...grows(TOAST_RADIUS).enter, translate: [0, away()] }}
        exit={{ ...grows(TOAST_RADIUS).exit, translate: [0, away()] }}
        // A click does what the notification is for, or sends it away if it's for nothing.
        onClick={() => {
          if (dropped || gone()) return;
          if (notifications.hasDefault(n)) notifications.invoke(n.id, "default");
          else notifications.dismiss(n.id);
        }}
        onRightClick={() => notifications.dismiss(n.id)}
        onPress={(event) => {
          if (event.button !== 1 || gone()) return;
          pressed = event.x;
          keep();
        }}
        onDrag={(event) => {
          if (pressed === null) return;
          const far = event.x - pressed;
          if (dragged() === null && Math.abs(far) < SLOP) return;
          setDragged(far);
        }}
        onRelease={({ button }) => button === 1 && release()}
        onNear={(event) => {
          inside = event.inside;
          wait();
        }}
      >
        <box style={{ flexDirection: "column" }} {...growsWith}>
          <box style={{ flexDirection: "row", gap: 12, alignItems: "start" }}>
            <image icon={picture(n)} size={32} />
            <box
              style={{ flexDirection: "column", gap: 2, flexGrow: 1, flexShrink: 1, minWidth: 0 }}
            >
              <text style={{ fontWeight: 700, lineClamp: 1 }}>
                {plain(n.summary) || n.app || "Notification"}
              </text>
              <Show when={plain(n.body)}>
                <text style={{ fontSize: 13, color: "fg/0.7" }}>{plain(n.body)}</text>
              </Show>
            </box>
            {/* Its icon lines up with the title, and its round hover with the corner. */}
            <Close notification={n} style={{ margin: [-4, -4, 0, 0] }} />
          </box>
          <Show when={buttons(n).length > 0}>
            <box style={{ flexDirection: "row", gap: 6, justifyContent: "end", paddingTop: 10 }}>
              <For each={buttons(n)}>
                {([key, label]) => (
                  <Button
                    label={label}
                    style={{ background: "fg/0.1", flexGrow: 1, flexShrink: 1, minWidth: 0 }}
                    onClick={() => notifications.invoke(n.id, key)}
                  />
                )}
              </For>
            </box>
          </Show>
        </box>
      </box>
    );
  };

  return (
    <Surface
      output={props.output}
      layer="overlay"
      z={DEPTH.shell}
      attach={props.from ? { to: props.from, side: side(), align: "end", gap: APART } : undefined}
      anchor={props.from ? undefined : [up() ? "bottom" : "top", "right"]}
      style={{
        flexDirection: up() ? "column-reverse" : "column", alignItems: "end", gap: APART,
        margin: props.margin ?? 8,
      }}
    >
      <Show when={!props.held}>
        <For each={showing().slice(0, MOST)}>{(n) => <Toast n={n} />}</For>
        <Show when={showing().length > MOST}>
          <box
            style={{
              material: "glass", borderRadius: 14, height: 28, padding: [0, 12],
              alignItems: "center", alignSelf: "center",
              cursor: props.onMore ? "pointer" : "default",
            }}
            enter={{ opacity: 0 }}
            exit={{ opacity: 0 }}
            onClick={() => props.onMore?.()}
          >
            <text style={{ fontSize: 13, fontWeight: 600 }}>{`+${showing().length - MOST} More`}</text>
          </box>
        </Show>
      </Show>
    </Surface>
  );
}
