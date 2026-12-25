// The password prompt: what shows when an app needs admin rights and polkit asks who's there. It's
// in the middle of an output, over everything else, and keeps the keyboard until it's answered or
// refused. It shows what it's asked in a `PromptRequest`, and hands back what's typed.

import { Surface, type InputNode, type KeyEvent } from "bento";
import { createEffect, createSignal, For, Show } from "solid-js";
import { Button, DEPTH, grows, growsWith } from "bento:modules/ui";

/** Someone who can give the rights. */
export interface PromptUser {
  /** Their login, like `ada`. */
  id: string;
  name: string;
  /** Their picture's path, if they have one. */
  picture?: string | null;
}

/** What's asked, as polkit and the system's login word it. */
export interface PromptRequest {
  /** What the app wants to do. */
  message: string;
  /** Which action it's for: the command `pkexec` runs, or else polkit's name of the action. */
  action: string;
  /** Who can give the rights. */
  users: PromptUser[];
  /** Who's asked now, by their `id`. */
  user: string;
  /** What to type, or without one, what to do instead, like touching the fingerprint reader. */
  ask: { label: string; hidden: boolean } | { wait: string; icon: string };
  /** What went wrong last, like a wrong password. */
  error?: string;
  /** Whether what was typed is being checked. */
  checking?: boolean;
}

export interface PasswordPromptProps {
  /** The output it's on. */
  output: string;
  /** What's asked, or `null` to go away. */
  request: PromptRequest | null;
  onAnswer?: (text: string) => void;
  onUser?: (id: string) => void;
  onCancel?: () => void;
  /** MOCK: a dialog, or a line like the launcher's. */
  layout?: "dialog" | "line";
  /** MOCK: who to authenticate as, in a list that opens in place, or all of them side by side. */
  choice?: "list" | "faces";
  /** MOCK: whether the desktop behind it goes dark. */
  dim?: boolean;
}

const RADIUS = 26;
const WIDTH = { dialog: 400, line: 620 };
/** The colour of what's wrong, as in the workspace editor. */
const WRONG = "#e5484d";
/** How long a message is in the middle, before it reads better from the start. */
const SHORT = 160;
/** How many of who can be asked are listed without scrolling. */
const LIST = 5;
/** How far the prompt stays from the output's edges. */
const EDGE = 24;

export function PasswordPrompt(props: PasswordPromptProps) {
  return (
    <>
      {/* It takes the presses meant for the desktop, so nothing behind can be used meanwhile, and
          one that misses the prompt doesn't refuse it. */}
      <Show when={props.request}>
        <Surface
          output="all"
          layer="overlay"
          z={DEPTH.prompt - 1}
          anchor={["top", "right", "bottom", "left"]}
        >
          <box
            style={{ flexGrow: 1, background: props.dim === false ? "#00000001" : "#00000066" }}
            enter={{ opacity: 0 }}
            exit={{ opacity: 0 }}
            onPress={() => {}}
          />
        </Surface>
      </Show>
      <Show when={props.request}>
        <Prompt {...props} request={props.request!} />
      </Show>
    </>
  );
}

function Prompt(props: PasswordPromptProps & { request: PromptRequest }) {
  const [field, setField] = createSignal<InputNode | null>(null);
  // Whether who can be asked is listed.
  const [listing, setListing] = createSignal(false);
  const request = () => props.request;
  const line = () => props.layout === "line";
  const pick = (id: string) => {
    setListing(false);
    if (id !== request().user) props.onUser?.(id);
    field()?.focus();
  };
  const answer = () => !request().checking && props.onAnswer?.(field()?.text ?? "");
  // A wrong one is typed again from nothing.
  createEffect(
    () => request().error,
    (error) => {
      if (error) field()?.setText("");
    },
  );
  // Up and Down go through who can be asked.
  const key = (event: KeyEvent) => {
    const by = event.key === "Down" ? 1 : event.key === "Up" ? -1 : 0;
    const users = request().users;
    if (!event.pressed || !by || users.length < 2 || request().checking) return false;
    const at = users.findIndex((user) => user.id === request().user);
    props.onUser?.(users[(at + by + users.length) % users.length].id);
    return true;
  };
  const parts = { props, listing, setListing, pick, answer, setField };
  return (
    <Surface
      output={props.output}
      layer="overlay"
      z={DEPTH.prompt}
      keyboard="exclusive"
      style={{ margin: EDGE }}
      onKey={key}
      onEscape={() => (listing() ? setListing(false) : props.onCancel?.())}
    >
      <box
        style={{ material: "glass", borderRadius: RADIUS, overflow: "hidden" }}
        {...grows(RADIUS)}
      >
        <box
          style={{ flexDirection: "column", width: line() ? WIDTH.line : WIDTH.dialog }}
          {...growsWith}
        >
          {line() ? <Line {...parts} /> : <Dialog {...parts} />}
        </box>
      </box>
    </Surface>
  );
}

interface Parts {
  props: PasswordPromptProps & { request: PromptRequest };
  listing: () => boolean;
  setListing: (open: boolean) => void;
  pick: (id: string) => void;
  answer: () => void;
  setField: (field: InputNode) => void;
}

/** A dialog, as libadwaita's: what's asked, who's asked, the field, and its two buttons. */
function Dialog(parts: Parts) {
  const request = () => parts.props.request;
  return (
    <box style={{ flexDirection: "column", alignItems: "stretch", gap: 14, padding: 20 }}>
      <box style={{ flexDirection: "column", alignItems: "center", gap: 8 }}>
        <image icon="dialog-password-symbolic" size={32} style={{ color: "accent" }} />
        <text style={{ fontSize: 18, fontWeight: 800 }}>Authentication Required</text>
      </box>
      <Words request={request()} centred />
      <Show
        when={parts.props.choice === "faces" && request().users.length > 1}
        fallback={<UserList {...parts} />}
      >
        <Faces {...parts} />
      </Show>
      <Answer {...parts} />
      <Wrong request={request()} centred />
      <box style={{ flexDirection: "row", gap: 10 }}>
        <Button
          label="Cancel"
          style={{ flexGrow: 1, flexBasis: 0, height: 36, borderRadius: 18, background: "fg/0.08" }}
          onClick={() => parts.props.onCancel?.()}
        />
        <Show when={"label" in request().ask}>
          <Button
            label={request().checking ? "Checking…" : "Authenticate"}
            active
            style={{
              flexGrow: 1, flexBasis: 0, height: 36, borderRadius: 18,
              opacity: request().checking ? 0.6 : 1,
            }}
            onClick={parts.answer}
          />
        </Show>
      </box>
    </box>
  );
}

/** A line, as the launcher's: the words small over one big field, with Enter to answer. */
function Line(parts: Parts) {
  const request = () => parts.props.request;
  return (
    <box style={{ flexDirection: "column", gap: 10, padding: [16, 16, 12, 16] }}>
      <box style={{ flexDirection: "row", alignItems: "start", gap: 12, padding: [0, 4] }}>
        <image icon="dialog-password-symbolic" size={20} style={{ color: "accent" }} />
        <box style={{ flexGrow: 1, flexShrink: 1, minWidth: 0 }}>
          <Words request={request()} />
        </box>
      </box>
      <Show when={request().users.length > 1}>
        <UserList {...parts} />
      </Show>
      <box style={{ flexDirection: "row", alignItems: "center", gap: 10 }}>
        <Show when={request().users.length === 1}>
          <Avatar user={request().users[0]} size={36} />
        </Show>
        <box style={{ flexGrow: 1, flexShrink: 1, minWidth: 0, flexDirection: "column" }}>
          <Answer {...parts} />
        </box>
        <Button
          icon="window-close-symbolic"
          style={{ width: 36, height: 36, borderRadius: 18, background: "fg/0.08" }}
          onClick={() => parts.props.onCancel?.()}
        />
      </box>
      <Wrong request={request()} />
    </box>
  );
}

/** What's asked, and which action it's for, whole, since it's what's being allowed. It scrolls
 * only where the output has no more room for it. */
function Words(props: { request: PromptRequest; centred?: boolean }) {
  const align = () =>
    props.centred && props.request.message.length <= SHORT ? "center" : "start";
  return (
    <box
      style={{
        flexDirection: "column", gap: 6, overflow: "auto", alignItems: align(), textAlign: align(),
      }}
    >
      <text style={{ fontSize: 14 }}>{props.request.message}</text>
      <text style={{ fontSize: 12, fontFamily: "monospace", color: "fg/0.6" }}>
        {props.request.action}
      </text>
    </box>
  );
}

/** Where the answer is typed, or what to do instead. */
function Answer(parts: Parts) {
  const request = () => parts.props.request;
  const typed = () => {
    const ask = request().ask;
    return "label" in ask ? ask : null;
  };
  const wait = () => {
    const ask = request().ask;
    return "wait" in ask ? ask : null;
  };
  return (
    <>
      <Show when={typed()}>
        <box
          style={{
            padding: [10, 14], borderRadius: 14, background: "fg/0.08", fontSize: 16,
            borderWidth: request().error ? 1.5 : 0, borderColor: WRONG,
            opacity: request().checking ? 0.5 : 1,
          }}
        >
          <input
            ref={(node: InputNode) => parts.setField(node)}
            placeholder={typed()!.label}
            autofocus
            // What's typed while it's being checked isn't this answer's.
            onBeforeKey={() => request().checking}
            onSubmit={parts.answer}
          />
        </box>
      </Show>
      <Show when={wait()}>
        <box
          style={{
            flexDirection: "row", alignItems: "center", justifyContent: "center", gap: 12,
            padding: [12, 14], borderRadius: 14, background: "fg/0.08",
          }}
        >
          <image icon={wait()!.icon} size={24} style={{ color: "accent" }} />
          <text style={{ fontSize: 14, fontWeight: 600, flexShrink: 1 }}>{wait()!.wait}</text>
        </box>
      </Show>
    </>
  );
}

/** What went wrong last. It takes no room without anything to say. */
function Wrong(props: { request: PromptRequest; centred?: boolean }) {
  return (
    <Show when={props.request.error}>
      <text
        style={{
          fontSize: 13, fontWeight: 600, color: WRONG,
          alignSelf: props.centred ? "center" : "start", textAlign: props.centred ? "center" : "start",
        }}
        enter={{ opacity: 0 }}
      >
        {props.request.error}
      </text>
    </Show>
  );
}

/** A user's picture, or the first letter of their name. */
function Avatar(props: { user?: PromptUser; size: number }) {
  return (
    <box
      style={{
        width: props.size, height: props.size, borderRadius: props.size / 2, overflow: "hidden",
        flexShrink: 0, background: "accent/0.6", alignItems: "center", justifyContent: "center",
      }}
    >
      <Show
        when={props.user?.picture}
        fallback={
          <text style={{ fontWeight: 700, fontSize: props.size * 0.44, color: "#ffffff" }}>
            {(props.user?.name.trim().charAt(0) || "?").toUpperCase()}
          </text>
        }
      >
        <image icon={props.user!.picture!} size={props.size} />
      </Show>
    </box>
  );
}

/** Who's asked, which opens in place into everyone who can be. With only one, it just says who. */
function UserList(parts: Parts) {
  const request = () => parts.props.request;
  const several = () => request().users.length > 1;
  const shown = () =>
    parts.listing() ? request().users : request().users.filter((one) => one.id === request().user);
  return (
    <box
      style={{
        flexDirection: "column", borderRadius: 14, background: several() ? "fg/0.08" : undefined,
        padding: several() ? 4 : 0, maxHeight: LIST * 40 + 8,
        // Only a long one scrolls: what scrolls last gives way first where the output is short of
        // room, and that's to be the message, not who's asked.
        overflow: shown().length > LIST ? "auto" : "hidden", flexShrink: 0,
      }}
    >
      <For each={shown()}>
        {(user) => (
          <box
            style={{
              flexDirection: "row", alignItems: "center", gap: 10, padding: [6, 10, 6, 8],
              borderRadius: 10, flexShrink: 0, justifyContent: several() ? "start" : "center",
              ":hover": several() ? { background: "fg/0.1" } : undefined,
            }}
            onClick={several() && !request().checking
              ? () => (parts.listing() ? parts.pick(user.id) : parts.setListing(true))
              : undefined}
          >
            <Avatar user={user} size={28} />
            <text style={{ fontWeight: 600, lineClamp: 1, flexShrink: 1, minWidth: 0 }}>{user.name}</text>
            <Show when={several()}>
              <text style={{ fontSize: 12, color: "fg/0.6", lineClamp: 1, flexShrink: 0 }}>{user.id}</text>
              <box style={{ flexGrow: 1 }} />
              <Show when={!parts.listing() || user.id === request().user}>
                <image
                  icon={parts.listing() ? "object-select-symbolic" : "pan-down-symbolic"}
                  size={16}
                  style={{ color: parts.listing() ? "accent" : "fg/0.6" }}
                />
              </Show>
            </Show>
          </box>
        )}
      </For>
    </box>
  );
}

/** Everyone who can be asked, side by side, with who is lit. */
function Faces(parts: Parts) {
  const request = () => parts.props.request;
  return (
    <box style={{ flexDirection: "row", justifyContent: "center", flexWrap: "wrap", gap: 6 }}>
      <For each={request().users}>
        {(user) => {
          const lit = () => user.id === request().user;
          return (
            <box
              style={{
                flexDirection: "column", alignItems: "center", gap: 6, width: 108,
                padding: [10, 6, 8, 6], borderRadius: 14, opacity: lit() ? 1 : 0.6,
                background: lit() ? "fg/0.1" : undefined, ":hover": { background: "fg/0.14" },
              }}
              onClick={() => !request().checking && parts.pick(user.id)}
            >
              <Avatar user={user} size={44} />
              <text style={{ fontSize: 13, fontWeight: 600, lineClamp: 1, maxWidth: 96 }}>
                {user.name}
              </text>
            </box>
          );
        }}
      </For>
    </box>
  );
}
