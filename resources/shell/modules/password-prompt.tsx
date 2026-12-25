// The password prompt: what shows when an app needs admin rights and polkit asks who's there. It's
// in the middle of the current output, over everything else with the desktop dark behind it, and
// keeps the keyboard until it's answered or refused. Escape and Cancel refuse it.
//
// While it's placed, bento is what asks for the session; without it, another program can be.

import {
  Surface, authenticate, command, currentOutput, data, focusedOutput, outputs,
  type AuthenticationRequest, type AuthenticationUser, type InputNode, type KeyEvent,
} from "bento";
import { createEffect, createMemo, createSignal, For, onCleanup, Show, untrack } from "solid-js";
import { Button, DEPTH, grows, growsWith } from "bento:modules/ui";

const RADIUS = 26;
const WIDTH = 400;
/** The colour of what's wrong, as in the workspace editor. */
const WRONG = "#e5484d";
/** How long a message is in the middle, before it reads better from the start. */
const SHORT = 160;
/** How many of who can be asked are listed without scrolling. */
const LIST = 5;
/** How far the prompt stays from the output's edges. */
const EDGE = 24;

/** The prompt, for a shell to place once. */
export function PasswordPrompt() {
  command("authentication-prompt", { on: true });
  onCleanup(() => command("authentication-prompt", { on: false }));
  const asked = () => data("authentication")?.request ?? null;
  return (
    <>
      {/* It takes the presses meant for the desktop, so nothing behind can be used meanwhile, and
          one that misses the prompt doesn't refuse it. */}
      <Show when={asked()}>
        <Surface
          output="all"
          layer="overlay"
          z={DEPTH.prompt - 1}
          anchor={["top", "right", "bottom", "left"]}
        >
          <box
            style={{ flexGrow: 1, background: "#00000066" }}
            enter={{ opacity: 0 }}
            exit={{ opacity: 0 }}
            onPress={() => {}}
          />
        </Surface>
      </Show>
      {/* Made afresh for each request, so nothing typed for one is there for the next. */}
      <Show when={asked()?.id} keyed>
        <Prompt />
      </Show>
    </>
  );
}

function Prompt() {
  // What's asked, or as it goes, what was asked last.
  const first = untrack(() => data("authentication")!.request!);
  const request = createMemo<AuthenticationRequest>((last) => {
    const now = data("authentication")?.request;
    return now?.id === first.id ? now : last ?? first;
  });
  // The output it's asked on, for as long as that's there.
  const wanted = untrack(() => currentOutput() ?? focusedOutput());
  const output = () => (wanted && outputs().includes(wanted) ? wanted : outputs()[0]);
  const [field, setField] = createSignal<InputNode | null>(null);
  // Whether who can be asked is listed.
  const [listing, setListing] = createSignal(false);
  const cancel = () => command("authentication-cancel", {});
  const pick = (id: string) => {
    setListing(false);
    command("authentication-user", { id });
    field()?.focus();
  };
  const answer = () => {
    const input = field();
    const { ask, checking } = request();
    if (input && ask && "label" in ask && !checking) authenticate(input);
  };
  // What was typed was looked at, or was for someone else: the next is typed from nothing.
  createEffect(
    () => request().turn,
    (turn, before) => {
      if (before !== undefined && turn !== before) field()?.setText("");
    },
  );
  // Up and Down go through who can be asked.
  const key = (event: KeyEvent) => {
    const by = event.key === "Down" ? 1 : event.key === "Up" ? -1 : 0;
    const { users, user, checking } = request();
    if (!event.pressed || !by || users.length < 2 || checking) return false;
    const at = users.findIndex((one) => one.id === user);
    command("authentication-user", { id: users[(at + by + users.length) % users.length].id });
    return true;
  };
  return (
    <Surface
      output={output()}
      layer="overlay"
      z={DEPTH.prompt}
      keyboard="exclusive"
      style={{ margin: EDGE }}
      onKey={key}
      onEscape={() => (listing() ? setListing(false) : cancel())}
    >
      <box
        style={{ material: "glass", borderRadius: RADIUS, overflow: "hidden" }}
        {...grows(RADIUS)}
      >
        <box
          style={{
            flexDirection: "column", alignItems: "stretch", gap: 14, padding: 20, width: WIDTH,
          }}
          {...growsWith}
        >
          <box style={{ flexDirection: "column", alignItems: "center", gap: 8 }}>
            <image icon="dialog-password-symbolic" size={32} style={{ color: "accent" }} />
            <text style={{ fontSize: 18, fontWeight: 800 }}>Authentication Required</text>
          </box>
          <Words request={request()} />
          <UserList
            request={request()}
            open={listing()}
            onOpen={() => setListing(true)}
            onPick={pick}
          />
          <Answer request={request()} ref={setField} onAnswer={answer} />
          <Remarks request={request()} />
          <Buttons request={request()} onCancel={cancel} onAnswer={answer} />
        </box>
      </box>
    </Surface>
  );
}

/** Its two buttons, or only Cancel where there's nothing to type. */
function Buttons(props: {
  request: AuthenticationRequest;
  onCancel: () => void;
  onAnswer: () => void;
}) {
  const shape = { flexGrow: 1, flexBasis: 0, height: 36, borderRadius: 18 };
  const waits = () => props.request.ask !== null && "wait" in props.request.ask;
  const over = () => props.request.ask !== null && "retry" in props.request.ask;
  const ready = () => props.request.ask !== null && !props.request.checking;
  return (
    <box style={{ flexDirection: "row", gap: 10 }}>
      <Button
        label="Cancel"
        style={{ ...shape, background: "fg/0.08" }}
        onClick={props.onCancel}
      />
      <Show when={!waits()}>
        <Button
          label={over() ? "Try Again" : props.request.checking ? "Checking…" : "Authenticate"}
          active
          style={{ ...shape, opacity: ready() ? 1 : 0.6 }}
          onClick={() => (over() ? command("authentication-retry", {}) : props.onAnswer())}
        />
      </Show>
    </box>
  );
}

/** What's asked, and which action it's for, whole, since it's what's being allowed. It scrolls
 * only where the output has no more room for it. */
function Words(props: { request: AuthenticationRequest }) {
  const align = () => (props.request.message.length <= SHORT ? "center" : "start");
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

/** Where the answer is typed, or what to do instead, like touching the fingerprint reader. */
function Answer(props: {
  request: AuthenticationRequest;
  ref: (field: InputNode | null) => void;
  onAnswer: () => void;
}) {
  // Until the login asks, it's taken to be for a password, for typing to start right away.
  const typed = () => {
    const ask = props.request.ask;
    if (!ask) return { label: "Password", hidden: true };
    return "label" in ask ? ask : null;
  };
  const wait = () => {
    const ask = props.request.ask;
    return ask && "wait" in ask ? ask.wait : null;
  };
  return (
    <>
      <Show when={typed()}>
        <box
          style={{
            padding: [10, 14], borderRadius: 14, background: "fg/0.08", fontSize: 16,
            borderWidth: props.request.error ? 1.5 : 0, borderColor: WRONG,
            opacity: props.request.checking ? 0.5 : 1,
          }}
        >
          <Field
            // As it goes, there's nothing to type anymore.
            label={typed()?.label || "Password"}
            hidden={typed()?.hidden ?? true}
            checking={props.request.checking}
            ref={props.ref}
            onAnswer={props.onAnswer}
          />
        </box>
      </Show>
      <Show when={wait() !== null}>
        <box
          style={{
            flexDirection: "row", alignItems: "center", justifyContent: "center", gap: 12,
            padding: [12, 14], borderRadius: 14, background: "fg/0.08",
          }}
        >
          <image icon={waitIcon(wait() ?? "")} size={24} style={{ color: "accent" }} />
          <text style={{ fontSize: 14, fontWeight: 600, flexShrink: 1 }}>{wait()}</text>
        </box>
      </Show>
    </>
  );
}

function Field(props: {
  label: string;
  hidden: boolean;
  checking: boolean;
  ref: (field: InputNode | null) => void;
  onAnswer: () => void;
}) {
  onCleanup(() => props.ref(null));
  return (
    <input
      ref={(node: InputNode) => props.ref(node)}
      placeholder={props.label}
      secret={props.hidden}
      autofocus
      // What's typed while it's being checked isn't this answer's.
      onBeforeKey={(event) => props.checking && event.key !== "Escape"}
      onSubmit={props.onAnswer}
    />
  );
}

/** The icon for what the login says to do, which it only says in words. */
const waitIcon = (words: string) =>
  /finger/i.test(words) ? "auth-fingerprint-symbolic"
    : /\bface\b/i.test(words) ? "auth-face-symbolic" : "dialog-information-symbolic";

/** What went wrong last, and what the login says besides, like that the password expires soon.
 * They take no room without anything to say. */
function Remarks(props: { request: AuthenticationRequest }) {
  return (
    <>
      <Show when={props.request.error}>
        <text
          style={{
            fontSize: 13, fontWeight: 600, color: WRONG, alignSelf: "center", textAlign: "center",
          }}
          enter={{ opacity: 0 }}
        >
          {props.request.error}
        </text>
      </Show>
      <Show when={props.request.note}>
        <text
          style={{ fontSize: 13, color: "fg/0.7", alignSelf: "center", textAlign: "center" }}
          enter={{ opacity: 0 }}
        >
          {props.request.note}
        </text>
      </Show>
    </>
  );
}

/** A user's picture, or the first letter of their name. */
function Avatar(props: { user: AuthenticationUser; size: number }) {
  return (
    <box
      style={{
        width: props.size, height: props.size, borderRadius: props.size / 2, overflow: "hidden",
        flexShrink: 0, background: "accent/0.6", alignItems: "center", justifyContent: "center",
      }}
    >
      <Show
        when={props.user.picture}
        fallback={
          <text style={{ fontWeight: 700, fontSize: props.size * 0.44, color: "#ffffff" }}>
            {(props.user.name.trim().charAt(0) || "?").toUpperCase()}
          </text>
        }
      >
        <image icon={props.user.picture!} size={props.size} />
      </Show>
    </box>
  );
}

/** Who's asked, which opens in place into everyone who can be. With only one, it just says who. */
function UserList(props: {
  request: AuthenticationRequest;
  open: boolean;
  onOpen: () => void;
  onPick: (id: string) => void;
}) {
  const users = () => props.request.users;
  const several = () => users().length > 1;
  const shown = () =>
    props.open ? users() : users().filter((one) => one.id === props.request.user);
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
            onClick={several() && !props.request.checking
              ? () => (props.open ? props.onPick(user.id) : props.onOpen())
              : undefined}
          >
            <Avatar user={user} size={28} />
            <text style={{ fontWeight: 600, lineClamp: 1, flexShrink: 1, minWidth: 0 }}>{user.name}</text>
            <Show when={several()}>
              <text style={{ fontSize: 12, color: "fg/0.6", lineClamp: 1, flexShrink: 0 }}>{user.id}</text>
              <box style={{ flexGrow: 1 }} />
              <Show when={!props.open || user.id === props.request.user}>
                <image
                  icon={props.open ? "object-select-symbolic" : "pan-down-symbolic"}
                  size={16}
                  style={{ color: props.open ? "accent" : "fg/0.6" }}
                />
              </Show>
            </Show>
          </box>
        )}
      </For>
    </box>
  );
}
