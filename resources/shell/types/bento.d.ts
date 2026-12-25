// bento's shell API: what a shell, or one of its modules, is written against.
//
// A shell is TSX with Solid 2.0: components that run once, and values that update exactly what
// reads them. bento compiles `.tsx`, `.ts` and `.jsx` files itself as it loads them, with Solid's
// own compiler, so there's nothing to install or build. A file can hold a whole shell or one
// module, and imports others:
//
//   import { Surface, now } from "bento";
//   import { createSignal, For, Show } from "solid-js";
//   import { Clock } from "bento:modules/clock";
//   import { Bar } from "./bar";
//
// The shell that runs is chosen in bento's config, `shell { script "windows" }`, or in bento's
// settings: one of bento's own shells by name, or a file of one's own, by its path, which bento
// loads again when any of its files changes. Its default export is the root component. One of
// bento's own is a start for one's own:
//
//   export { default } from "bento:shells/unix";
//
// `bento:modules/<name>` is bento's module of that name, and `bento:shells/<name>` bento's shell.
// Nothing takes their place: a module of one's own is a file of one's own, imported by its path,
// like `import Clock from "./my-clock"`, and kept up by whoever made it.
//
// bento's own shells are `unix`, islands along the top, and `windows`, a taskbar along the
// bottom. What modules there are, and what each has, an editor shows: bento keeps a copy of its
// modules, its shells, this file and Solid's types in `~/.local/share/bento/shell/`, with a
// `tsconfig.json` there that a shell's own extends: see "The shell" in bento's README.
//
// This is the first cut of the API. The scene doesn't have paths, masks, gradients, shadows,
// blend modes or 3D transforms yet.

/** Calls `fn` once what's running now is done. */
declare function queueMicrotask(fn: () => void): void;

interface ImportMeta {
  /** The module's name: its file's name without the extension, like `taskbar`, which its
   * settings are kept by. */
  readonly name: string;
}

declare module "bento" {
  import type { Accessor, Element as SolidElement } from "solid-js";

  // ---------------------------------------------------------------------------------------------
  // Styles
  //
  // Styles are CSS's, written as objects: flexbox, margins, start and end, states, and text
  // styles that what a node holds inherits, with bento's own properties for what CSS has no word
  // for, like materials. A node's `style` is one object, or a list of them with later ones
  // winning, where `false`, `null` and `undefined` are skipped: `[s.button, on() && s.on]`.
  //
  // A node's place and size, corners, opacity, scale, blur, translation and drawn size move
  // there with bento's springs whenever they change, unless it says `animate: false`; they keep
  // their speed when sent somewhere else on the way, and never overshoot. Colours, borders and
  // text styles change at once.
  // ---------------------------------------------------------------------------------------------

  /** A colour: one of the theme's, at an opacity, or a fixed one. The theme's follow libadwaita,
   * light or dark: `fg` is the text colour, `accent` the system's accent, `window` the window
   * background. `"accent/0.6"` is the accent at 60%. */
  export type ThemeColor = "fg" | "accent" | "window";
  export type Paint = ThemeColor | `${ThemeColor}/${number}` | `#${string}`;

  /** Logical pixels, or a percentage of the node's own size. */
  export type Offset = number | `${number}%`;

  /** Logical pixels, a percentage of the parent, or `"auto"`. */
  export type Length = number | `${number}%` | "auto";

  /** All four sides, vertical and horizontal, or top, right, bottom and left, as in CSS. */
  export type Sides<T = number> = T | [T, T] | [T, T, T] | [T, T, T, T];

  /** What a shape is made of. `glass`, `acrylic` and `mica` are bento's materials, set in its
   * settings, the same behind the shell as behind apps:
   * - `solid`: its `background` alone;
   * - `mica`: the wallpaper alone, blurred and tinted, never the windows behind;
   * - `acrylic`: what's behind, blurred and tinted;
   * - `glass`: what's behind, blurred and refracted through a bezel.
   * Shapes of glass, acrylic or mica that come close melt together, as one piece, when they're
   * in surfaces of the same layer and the same `z`, its depth. */
  export type Material = "none" | "solid" | "mica" | "acrylic" | "glass";

  export type Align = "start" | "center" | "end" | "stretch" | "baseline";

  /** What's moved by springs, for `transition`. `frame` is a node's place and size from the
   * layout. */
  export type Motion = "frame" | "opacity" | "radius" | "scale" | "blur" | "translate" | "drawSize";

  export interface LayoutStyle {
    /** `"none"` leaves it out of the layout: neither drawn nor hit, nor taking room. Hidden and
     * shown with it, a node goes to its `exit` pose first, and comes from its `enter` pose. */
    display?: "flex" | "none";
    /** `"hidden"` leaves it undrawn and deaf to the pointer, keeping its room. */
    visibility?: "visible" | "hidden";
    flexDirection?: "row" | "column" | "row-reverse" | "column-reverse";
    flexWrap?: "nowrap" | "wrap";
    justifyContent?: "start" | "center" | "end" | "space-between" | "space-around" | "space-evenly";
    alignItems?: Align;
    alignSelf?: Align;
    alignContent?: "start" | "center" | "end" | "stretch" | "space-between" | "space-around";
    flexGrow?: number;
    flexShrink?: number;
    flexBasis?: Length;
    gap?: number;
    rowGap?: number;
    columnGap?: number;
    width?: Length;
    height?: Length;
    minWidth?: Length;
    minHeight?: Length;
    maxWidth?: Length;
    maxHeight?: Length;
    aspectRatio?: number;
    padding?: Sides;
    paddingTop?: number;
    paddingRight?: number;
    paddingBottom?: number;
    paddingLeft?: number;
    margin?: Sides<number | "auto">;
    marginTop?: number | "auto";
    marginRight?: number | "auto";
    marginBottom?: number | "auto";
    marginLeft?: number | "auto";
    /** `"absolute"` takes it out of the flow, placed by `top`, `right`, `bottom` and `left` in
     * its parent. */
    position?: "relative" | "absolute";
    top?: Length;
    right?: Length;
    bottom?: Length;
    left?: Length;
    inset?: Sides<Length>;
  }

  export interface LookStyle {
    background?: Paint;
    material?: Material;
    /** A material's tint, over bento's own shade. */
    tint?: Paint;
    /** Each corner's radius: all, or top left, top right, bottom right and bottom left. */
    borderRadius?: number | [number, number, number, number];
    borderWidth?: number;
    borderColor?: Paint;
    opacity?: number;
    /** How big it's drawn around its middle, with what it holds, as a fraction of its size. */
    scale?: number;
    /** How far it's drawn from its place, `[x, y]`, without moving anything else: pixels, or a
     * percentage of its own size, like `[0, "100%"]` for its whole height down. */
    translate?: [Offset, Offset];
    /** How big its own shape is drawn in its place, `[width, height]`, without scaling what it
     * holds, in pixels or percentages of its place's size: a shape that grows out of a point is
     * drawn from `[0, 0]`, and one that slides out of its bottom edge from `["100%", 0]`. `null`
     * is its place's size. */
    drawSize?: [Offset, Offset] | null;
    /** Where in its place its shape is held while it's drawn at another size: its middle, an
     * edge, or a corner, like `"bottom right"`, as a panel slides out of a bar from there. */
    drawFrom?: "center" | Edge | `${"top" | "bottom"} ${"left" | "right"}`;
    /** How blurred it's drawn, with what it holds, in logical pixels. */
    blur?: number;
    /** `"hidden"` cuts what it holds to its shape, rounded corners and all. `"auto"` and
     * `"scroll"`, the same, cut it too, and what it holds scrolls in it with a wheel, a touchpad
     * or the scrollbar bento draws, as far as it reaches. Where its surface would go past the
     * output's edge, or past the room beside what it comes out of, what scrolls gives way, the
     * last first, so the surface fits, and takes the room back as there's more: nothing above
     * it has to say how tall it may be. */
    overflow?: "visible" | "hidden" | "auto" | "scroll";
    /** `"none"` leaves out the scrollbar bento draws on what scrolls, for one of its own. */
    scrollbarWidth?: "auto" | "none";
    /** How the pointer looks over it: a hand over what has a click handler, unless it says. */
    cursor?: "default" | "pointer" | "text" | "grab";
  }

  /** Text styles. Like CSS, they're inherited: text takes them from the nearest node above it
   * that sets them, and a symbolic icon is drawn in the `color` it inherits. */
  export interface TextStyle {
    color?: Paint;
    fontSize?: number;
    fontWeight?: number | "normal" | "bold";
    fontFamily?: string;
    textAlign?: "start" | "center" | "end";
    fontVariantNumeric?: "normal" | "tabular-nums";
    /** `1` keeps text on one line, cut with an ellipsis where it doesn't fit. */
    lineClamp?: 1 | "none";
  }

  export interface MotionStyle {
    /** How long its moves take, in seconds: all of them, or each kind's. Unset, they take as long
     * as bento's windows do, with bento's animation settings. */
    transition?: number | Partial<Record<Motion, number | null>>;
    /** `false` puts it at its place at once whenever the layout moves it. */
    animate?: boolean;
  }

  export interface Style extends LayoutStyle, LookStyle, TextStyle, MotionStyle {
    /** While the pointer is on it or on what it holds, as in CSS. A node with a `:hover` style
     * takes the pointer. */
    ":hover"?: Style;
    /** While it's pressed. */
    ":active"?: Style;
    /** While it, an input, has the keys. */
    ":focus"?: Style;
  }

  export type StyleProp = Style | false | null | undefined | readonly StyleProp[];

  /** A pose: what a node can start from or end at by springs alone, for `enter`, `exit` and
   * `jump()`, with how fast it goes there. */
  export type Pose = Pick<
    Style,
    "opacity" | "scale" | "blur" | "translate" | "drawSize" | "borderRadius" | "transition"
  >;

  /** Names styles, and checks them: `const s = css({ bar: { ... }, item: { ... } })`. */
  export function css<const T extends Record<string, Style>>(styles: T): T;

  // ---------------------------------------------------------------------------------------------
  // Nodes
  // ---------------------------------------------------------------------------------------------

  /** A rectangle on the output, in logical pixels. */
  export interface Rect {
    x: number;
    y: number;
    width: number;
    height: number;
  }

  /** What a press, a click or a drag says. `x` and `y` are on the output, `offsetX` and
   * `offsetY` on the node, as it's drawn now, `frame`. */
  export interface PointerEvent {
    /** Where on the output, which a click and a press say. */
    x: number;
    y: number;
    /** The output it's on, which a click and a press say. */
    output?: OutputName;
    offsetX: number;
    offsetY: number;
    frame: Rect;
    /** 1, 2 or 3: left, middle or right. A touch or a pen is 1. A drag doesn't say. */
    button?: 1 | 2 | 3;
  }

  export interface KeyEvent {
    /** Its keysym's name, like "a", "Return", "Escape" or "Down". */
    key: string;
    /** What it types, if anything. */
    text: string;
    pressed: boolean;
    repeat: boolean;
    shift: boolean;
    ctrl: boolean;
    alt: boolean;
    super: boolean;
  }

  /** A node in bento's scene, as a `ref` gets it. */
  export interface SceneNode {
    /** Where its layout puts it, whether it shows or not. As Solid applies changes once a
     * handler is done, `onLayout` is the way to follow it. */
    layout(): Rect | null;
    /** Where it's drawn now, on its way there, with its scale. */
    frame(): Rect | null;
    /** Puts it at `pose` at once, to move from there to where its style says. */
    jump(pose: Pose): void;
    /** Scrolls what it holds to `top` pixels from its top, as far as it goes, for one with
     * `overflow: "scroll"`. */
    scrollTo(top: number): void;
  }

  export interface InputNode extends SceneNode {
    /** Gives it the keys, while its surface has the keyboard. */
    focus(): void;
    blur(): void;
    /** What it holds. */
    readonly text: string;
    /** Replaces what it holds, without telling `onInput`. */
    setText(text: string): void;
  }

  export interface NodeProps {
    style?: StyleProp;
    /** Where it comes in from when it's added or shown, as CSS's `@starting-style`:
     * `enter={{ opacity: 0, scale: 0.9 }}`. */
    enter?: Pose;
    /** Where it goes before it's taken away or hidden: taken away, it stays in the scene, out of
     * the layout's flow at its last place and deaf to the pointer, until it gets there, and then
     * goes. What it holds goes to its own `exit` poses with it. Hidden with `display: "none"`
     * and shown again on the way, it turns around from where it is. */
    exit?: Pose;
    /** Its motion came to rest. */
    onRest?: () => void;
    /** Where its layout puts it changed, from the next frame: to size or place things by it. */
    onLayout?: (rect: Rect) => void;
    /** For one with `overflow: "scroll"`: how far what it holds is scrolled from its top, how
     * far it can be, and how tall it is, when any of them changed, as for a scrollbar. */
    onScrolled?: (event: { top: number; reach: number; height: number }) => void;
    /** Pressed and let go on it, with the left button, a touch or a pen. Having a press handler,
     * `onHover` or `onScroll`, it takes the pointer from what's below it; so does any shape,
     * with a `background`, `material` or border. The rest lets it through. */
    onClick?: (event: PointerEvent) => void;
    onMiddleClick?: (event: PointerEvent) => void;
    onRightClick?: (event: PointerEvent) => void;
    /** Pressed on it, with any button. */
    onPress?: (event: PointerEvent) => void;
    /** A press on it let go, wherever that is. */
    onRelease?: (event: { button: 1 | 2 | 3 }) => void;
    /** The pointer moved while a press on it is held. */
    onDrag?: (event: PointerEvent) => void;
    /** The pointer came onto it, or onto something it holds, or left. */
    onHover?: (event: { inside: boolean }) => void;
    onScroll?: (event: { dx: number; dy: number }) => void;
    /** The pointer came into its place or left it, whatever is there, in the shell or under it.
     * It takes nothing from the pointer: a zone, to know it's near. */
    onNear?: (event: { inside: boolean }) => void;
  }

  export interface BoxProps extends NodeProps {
    ref?: SceneNode | ((node: SceneNode) => void);
    /** Nodes. A string or a number directly in a box is a text of its own; for words with values
     * in them, `<text>` makes one run of them. */
    children?: JSX.Element;
  }

  export interface TextProps extends NodeProps {
    ref?: SceneNode | ((node: SceneNode) => void);
    /** Strings and numbers, as one run of text. */
    children?: string | number | false | null | (string | number | false | null | undefined)[];
  }

  export interface ImageProps extends NodeProps {
    ref?: SceneNode | ((node: SceneNode) => void);
    /** An icon by its name: one of bento's own, Phosphor's `ph-…-symbolic` that the shell has,
     * like `ph-cards-three-symbolic`, or one from the icon theme; or an image file by its path,
     * as tray icons and notifications give them. One whose name ends in `-symbolic` is drawn in
     * the text colour it inherits. */
    icon?: string;
    /** An image file by its path: PNG, JPEG, WebP or SVG. */
    src?: string;
    /** Its width and height, unless its style says. 16 when neither does. */
    size?: number;
  }

  export interface CopyProps extends NodeProps {
    ref?: SceneNode | ((node: SceneNode) => void);
    /** The window it shows, by its id: a live copy of it, fitted into the node and centred,
     * with the node's corner radius, without its border, focus ring or shadow, as an engine's
     * copy node shows one. The window stays where it is. bento draws copies over the rest of
     * their surfaces' layer, so nothing in the shell goes over one. Surfaces under the windows
     * don't show copies. */
    window?: number;
  }

  export interface InputProps extends NodeProps {
    ref?: InputNode | ((node: InputNode) => void);
    /** What it holds, set again whenever it changes. */
    value?: string;
    placeholder?: string;
    /** Hides what's typed, as for a password: it shows a dot for each character, and scripts get
     * no more than the dots either, from `text`, `onInput` and `onSubmit`, nor which keys are
     * typed, but for those like Return, Escape and the arrows. What's typed goes to polkit with
     * `authenticate()`, and it's emptied when this changes. */
    secret?: boolean;
    /** Every change to what it holds. */
    onInput?: (text: string) => void;
    /** Enter. */
    onSubmit?: (text: string) => void;
    /** Keys it doesn't use itself, like Up and Down: `true` says the key was used. */
    onKey?: (event: KeyEvent) => boolean | void;
    /** Every key, before it uses it: `true` says the key was used, and it isn't typed, like a
     * character that does something of its own. */
    onBeforeKey?: (event: KeyEvent) => boolean | void;
    /** Gives it the keys when it's made. */
    autofocus?: boolean;
    placeholderStyle?: StyleProp;
    caretStyle?: StyleProp;
    selectionStyle?: StyleProp;
  }

  // ---------------------------------------------------------------------------------------------
  // Surfaces
  //
  // A surface is what goes on an output: a bar, a panel, a launcher, a wallpaper. Everything else
  // is in one. Surfaces are placed the way Wayland's layer-shell places other programs':
  // anchored to edges, with margins, keeping room from the windows, in a layer. A `<Surface>`
  // can be rendered anywhere, inside another's tree too, as a module's flyout is: it goes on its
  // output all the same, and what's in it knows where it was rendered.
  // ---------------------------------------------------------------------------------------------

  /** An output, by its connector's name, like "DP-1". */
  export type OutputName = string;

  export type Edge = "top" | "right" | "bottom" | "left";

  /** Where a surface goes among what else is on the output, as in layer-shell: from the back,
   * `background`, `bottom`, the windows, `top`, fullscreen windows, `overlay`. Those under the
   * windows move with the workspaces. */
  export type Layer = "background" | "bottom" | "top" | "overlay";

  /** Its style's size and margins are the surface's; its margins are from the output's edges.
   * `position` and the insets mean nothing on a surface. */
  export interface SurfaceProps extends BoxProps {
    /** One output, every output (`"all"`, one surface each), or the one with the focus
     * (`"focused"`, made again on the output the focus goes to). What's in it knows which with
     * `useOutput()`. `"all"` unless it says. */
    output?: OutputName | "all" | "focused";
    /** Its layer. `"top"` unless it says, which is under fullscreen windows; a shell's bar that
     * stays over them is in `"overlay"`, with a negative `z` to stay under screenshot tools. */
    layer?: Layer;
    /** Where it goes in its layer: other programs' surfaces there are at 0, so it's below them
     * with a negative `z` and above them otherwise; among the shell's own, higher is in front,
     * and the same `z` goes in the order they came. 1 unless it says.
     *
     * Each `z` is a depth of its own, drawn over the depths behind it: its glass melts only with
     * the glass at its depth, and blurs what's behind it, the shell's own depths too, as a menu
     * over a bar blurs the bar. What should melt together, like a bar and what comes out of it,
     * goes at one `z`; `bento:modules/ui` names the depths its shells use, `DEPTH`. */
    z?: number;
    /** The edges it's held to, at its margins from them. Held to two opposite edges, it
     * stretches between them unless its style gives its size; else it's as big as what it
     * holds. Held to none, it's in the middle of the output. */
    anchor?: Edge[];
    /** Put beside a node rather than held to edges, as a flyout is over its button, or beside a
     * point on the output, as a menu is at the pointer: on `side` of it, `gap` away, lined up with
     * its `align`. Where there's no room on its side it goes on the other, and where there's no
     * room lined up with its start it lines up with its end, and the other way around; it's kept
     * on the output by its margins. */
    attach?: {
      to: SceneNode | { x: number; y: number };
      side?: Edge;
      align?: "start" | "center" | "end";
      gap?: number;
    };
    /** Keeps room for it along the edge it's held to, that windows stay out of: its size there
     * and its margin with `true`, which follows it as it grows, or that many pixels. It needs to
     * be held to one edge, or to one and both of those beside it. */
    reserve?: boolean | number;
    /** Whether it takes the keyboard from the apps: never, after a press on it until a press
     * elsewhere (`"on-demand"`), or as long as it shows (`"exclusive"`). Of those that want it,
     * the frontmost has it, other programs' overlays included. Keys go to the focused input in it first, then to `onKey`, and
     * Escape, unless something used it, to `onEscape`. */
    keyboard?: "none" | "on-demand" | "exclusive";
    /** A key, while it has the keyboard: `true` says it was used. */
    onKey?: (event: KeyEvent) => boolean | void;
    onEscape?: () => void;
    /** A press anywhere off it: on a window, the desktop or another surface. */
    onOutside?: () => void;
  }

  /** A surface, on one output, every output or the focused one. */
  export function Surface(props: SurfaceProps): JSX.Element;

  /** The output the surface it's in is on. */
  export function useOutput(): OutputName;

  /** Takes the keyboard from the apps for the surface it's in, as its `keyboard="exclusive"`
   * does, while `wanted` says so and the component that calls it is there: a panel that holds the
   * keyboard this way can't keep it once it's gone, or without having been shown. */
  export function useKeyboard(wanted: Accessor<boolean>): void;

  // ---------------------------------------------------------------------------------------------
  // bento's state, as signals and stores: each updates what reads it. Lists keep their items as
  // they change, by their `id`, so rows of a `<For>` stay.
  // ---------------------------------------------------------------------------------------------

  /** The outputs, by name. */
  export const outputs: Accessor<OutputName[]>;

  /** How big an output is, in logical pixels. */
  export function outputSize(output: OutputName): { width: number; height: number } | null;

  /** The output of `among` nearest to `from` on the desktop: `from` itself if it's one of them,
   * else the one with the smallest gap to it, then the one whose middle is nearer, then the one
   * further left, then up. The first of `among` from `null`, and `null` among none. It's for an
   * action that opens something that isn't on every output, like `popup.places(name)` says. */
  export function nearestOutput(from: OutputName | null, among: OutputName[]): OutputName | null;

  /** The output with the focused workspace, which has the window with the keyboard. */
  export const focusedOutput: Accessor<OutputName | null>;

  /** The output that workspace actions and the shell's are about and that new windows open on:
   * the one the pointer last came onto or was used on, or that last got the focus, whichever was
   * later. */
  export const currentOutput: Accessor<OutputName | null>;

  export interface Workspace {
    id: number;
    /** Its place on its output, from 0. */
    index: number;
    name: string | null;
    /** Whether it's the one its output shows. */
    active: boolean;
    /** Whether it has the focus. */
    focused: boolean;
  }

  /** The workspaces of an output. */
  export function workspaces(output: OutputName): Workspace[];

  export interface Window {
    id: number;
    /** Its app's id, which is a desktop entry's id without `.desktop`, or an app's `wmClass`. */
    appId: string | null;
    title: string | null;
    workspace: number | null;
    output: OutputName | null;
    /** Where it's headed on its workspace, with its border, whether that workspace is on screen or
     * not: from the top left of the workspace's view, the part an output shows, which is as big
     * as the output (`outputSize()`). A scrolling workspace's windows reach past it. `null` for
     * one that isn't anywhere, like a minimized one. */
    rect: Rect | null;
    /** Whether it's its workspace's active window, which has the focus when the workspace does. */
    active: boolean;
    focused: boolean;
    urgent: boolean;
    floating: boolean;
  }

  /** The windows, of every workspace, for a taskbar or previews. Those of a workspace come from
   * the front to the back, so they change places as they're raised; ids go up in the order windows
   * opened. `action("focus-window", [], { window: id })` raises one. */
  export function windows(): Window[];

  /** Whether the overview is open. `action("toggle-overview")` opens and closes it. */
  export const overviewOpen: Accessor<boolean>;

  export interface Touchpad {
    /** Whether it's on. `action("toggle-touchpad")` turns it off and back on. */
    on: boolean;
    /** Whether bento's settings have it off, which `toggle-touchpad` doesn't change. */
    offInConfig: boolean;
  }

  /** The touchpad, or `null` on a machine without one. */
  export const touchpad: Accessor<Touchpad | null>;

  /** Whether Caps Lock and Num Lock are on, or `null` until bento says. */
  export const lockKeys: Accessor<{ caps: boolean; num: boolean } | null>;

  /** Whether `output` shows a fullscreen window. */
  export function fullscreen(output: OutputName): boolean;

  export interface Minimap {
    /** The size of the view, the part of the workspace the output shows. */
    view: [number, number];
    /** The active workspace's tiles, where they're headed relative to the view's top left, in
     * logical pixels: a scrolling workspace's reach past the view on either side. */
    tiles: {
      id: number;
      x: number;
      y: number;
      w: number;
      h: number;
      /** Whether it's the workspace's active window. */
      active: boolean;
      floating: boolean;
    }[];
  }

  /** Where the windows of `output`'s active workspace sit, for a minimap.
   * @deprecated `windows()` says where every window is, as its `rect`, and `outputSize()` how big
   * the view is, for any workspace. */
  export function minimap(output: OutputName): Minimap | null;

  /** bento's own style, to line up with. */
  export interface BentoStyle {
    /** The gaps between windows, and from the screen's edges. */
    gaps: number;
    /** The windows' corner radius. */
    cornerRadius: number;
    /** Whether things move at all, and how much slower than usual. */
    animations: boolean;
    slowdown: number;
    /** How long bento's springs take to come most of the way, in seconds. */
    response: number;
    /** Whether bento draws its materials dark, with the system style. */
    dark: boolean;
  }
  export const bentoStyle: Accessor<BentoStyle>;

  /** What bento's config has for the shell: where the user is, which bento's settings set. */
  export interface ShellConfig {
    location: { name: string | null; latitude: number; longitude: number } | null;
  }
  export const config: Accessor<ShellConfig>;

  /** How long `ms` of motion takes with bento's animation settings: slower with a slowdown, and
   * none with animations off. */
  export function paced(ms: number): number;
  /** How long bento's springs take to come most of the way, in milliseconds. */
  export function settling(): number;

  // ---------------------------------------------------------------------------------------------
  // Doing things
  // ---------------------------------------------------------------------------------------------

  /** Runs a bento action, as a bind would: `action("spawn", ["foot"])`,
   * `action("focus-workspace", [], { workspace: id })`. */
  export function action(
    name: string,
    args?: (string | number | boolean)[],
    options?: { properties?: Record<string, unknown>; window?: number; workspace?: number },
  ): void;

  /** Listens to an action a module declares in its `meta`, which a bind runs as
   * `shell-action "name" args…`, with the current output. Listening inside a component, it stops
   * when the component goes. */
  export function onAction(
    name: string,
    fn: (event: { output: OutputName | null; args: string[] }) => void,
  ): void;

  export interface App {
    /** Its desktop entry's id, like `org.gnome.Nautilus.desktop`. */
    id: string;
    name: string;
    generic?: string;
    comment?: string;
    keywords: string[];
    icon?: string;
    /** The app id its windows have, when it isn't the entry's id without `.desktop`. */
    wmClass?: string;
  }
  /** The apps that show in launchers, sorted by name. */
  export function apps(): App[];
  /** Starts an app by its desktop entry's id. */
  export function launch(id: string): void;
  /** Loads an icon ahead of its first use, at `size`, so it shows in the first frame it's in. */
  export function preload(icon: string, size?: number): void;

  /** Runs `command` with `sh -c`, and says its exit code once it's over. */
  export function run(command: string): Promise<number>;

  /** Shows a notification. A `transient` one is only a toast, without a sound, and isn't kept. */
  export function notify(
    summary: string,
    body?: string,
    icon?: string,
    options?: { transient?: boolean },
  ): void;

  /** Calls `fn` after `ms`, and gives what cancels it. Inside a component, it's cancelled when
   * the component goes. */
  export function after(ms: number, fn: () => void): () => void;
  /** Calls `fn` every `ms`, and gives what stops it, like `after`. */
  export function every(ms: number, fn: () => void): () => void;
  /** The time, on the mark of every `ms`, 1000 unless it says: `const time = now()`. */
  export function now(ms?: number): Accessor<Date>;

  /** How `dateText` writes a date or a time, here in American English:
   * - `"time"`: `2:05 PM`, or `14:05`, as the user picked
   * - `"short"`: `Thu, Sep 24`
   * - `"long"`: `Thursday, September 24, 2026`
   * - `"numeric"`: `9/24/2026`
   * - `"month"`: `September 2026`
   * - `"weekday"`: `Thu`
   * - `"weekday-narrow"`: `Th`, for a calendar's columns
   * - `"day"`: `24`, in the language's own digits */
  export type DateStyle =
    | "time" | "short" | "long" | "numeric" | "month" | "weekday" | "weekday-narrow" | "day";
  /** A date or a time in the user's language, the way their region writes it. What reads it is
   * updated as they pick others. */
  export function dateText(at: Date, style: DateStyle): string;
  /** The day the user's weeks start on, from 0 for Sunday, as `Date.getDay()` has it. */
  export function weekStart(): number;

  /** What the shell notes for itself as it's used, its state, kept between runs by key, as a
   * signal and its setter: `const [quiet, setQuiet] = stored("doNotDisturb", false)`. Keys are
   * shared by every module, so a module of one's own puts its name in front of its keys. What
   * the user chooses is a setting instead, see `useModule`. */
  export function stored<T>(key: string, fallback: T): [Accessor<T>, (value: T) => void];

  // ---------------------------------------------------------------------------------------------
  // Settings and actions
  //
  // A module, or a shell, declares its settings and actions in its `meta`, the same way engines
  // do, and `useModule` hands them to bento. A setting is a typed value that a module declares
  // for what it shows, which every shell with the module shares, or a shell declares for itself.
  // The user's are in the shell's file, `~/.config/bento/shell.kdl` for bento's own shells, a
  // block for each module and shell by its name, and bento's settings show them:
  //
  //   taskbar {
  //       pinned "firefox" "org.gnome.Nautilus"
  //   }
  //
  // An action is something a bind runs, by its name in its block of the shell's file, and which
  // bento's settings list with bento's own:
  //
  //   export const meta = {
  //     settings: {
  //       pinned: { type: "string", list: true, default: [], description: "Apps pinned to it." },
  //     },
  //     actions: {
  //       "switch-audio-output": { description: "Switch to the next pinned output." },
  //     },
  //   } satisfies Meta;
  //   const { settings, setSetting } = useModule(import.meta, meta);
  //   settings.pinned; // string[]
  //   onAction("switch-audio-output", next);
  //
  // What a shell places a module with, its props, is the shell's own and not a setting; how a
  // module's props and settings go together is the module's to say.
  //
  // Where a shell shows a module's components is every module's, without either of them doing
  // anything: bento declares `placed` in the running shell's own block, a record of components by
  // their module and their name, like `loadouts.LoadoutPill`, with the monitors they show on, all
  // of them unless it names some, and whether they show at all. A component's monitor is its
  // surface's, or outside one, the `output` it's given; one on none, like a launcher that follows
  // the focus, shows or doesn't, on whatever monitor:
  //
  //   unix {
  //       placed {
  //           component name="loadouts.LoadoutPill" {
  //               monitors "DP-3"
  //           }
  //           component name="workspaces.Minimap" shown=false
  //       }
  //   }
  //
  // A shell with a setting of its own called `placed` keeps it, and bento doesn't place its components.
  // ---------------------------------------------------------------------------------------------

  /** The pages of bento's settings a setting can show on, by their id. bento fills this in for
   * editors, from the pages its settings have. */
  export interface SettingsPages {}

  /** The types a setting can have, as engines' have them. */
  export type SettingType =
    | "boolean"
    | "number"
    | "string"
    | "choice"
    | "size"
    | "color"
    | "gradient"
    /** A folder's path, with `~` at its start for the home folder, which bento's settings pick
     * with a folder chooser, or one of the user's standard folders by the name `user-dirs.dirs`
     * gives it, like `"$XDG_DOCUMENTS_DIR"`, which is where that is on each system. */
    | "folder"
    /** Apps pinned in order, some in named groups: always a list of `Pin`s, written as children,
     * `app "firefox"` and `group "Games" { app "steam"; }`. It never shows in bento's settings:
     * what declares it changes it where it shows. */
    | "pins"
    /** Records: always a list of objects with the `fields` it declares, each written as a child
     * named `item`, its fields of one value as properties and the rest as children, written like
     * settings: `place workspace="Main" monitor="DP-2"`. A field that isn't written is its
     * default, and a record field is empty. It starts empty, and never shows in bento's settings:
     * what declares it changes it where it shows. */
    | "record";

  /** A pinned app, by its desktop entry's id, or a named group of them. */
  export type Pin = string | { group: string; apps: string[] };

  /** A setting as a module or shell declares it. */
  export interface Setting {
    type: SettingType;
    /** Whether it's a list of values of its type, written as several. */
    list?: boolean;
    /** The values a `choice` takes. */
    choices?: readonly string[];
    /** Its value when the file doesn't set it, as the file writes it: `"50%"` for a size. A
     * size or gradient without one has none. */
    default?: unknown;
    /** What it is, which bento's settings show. */
    description?: string;
    /** The page of bento's settings it shows on. One that names none doesn't show there: it's
     * the module's to change where it shows, like pinned apps, and the file's. */
    page?: keyof SettingsPages;
    /** The group on that page it shows in, by its title, rather than one with the module's
     * name. */
    group?: string;
    /** For a record, what each one's node is named, like `"place"`. */
    item?: string;
    /** For a record, its fields, by name, declared as settings are. One without a default must
     * be written. */
    fields?: Record<string, Setting>;
  }

  /** An argument of an action, which binds write after its name. */
  export interface ActionArg {
    name: string;
    /** Unset, it's any value, and may be left out. */
    type?: "boolean" | "number" | "string" | "choice" | "size" | "workspace" | "monitor";
    /** Its value when it's left out. Arguments without one must be given. */
    default?: boolean | number | string;
    choices?: readonly string[];
    description?: string;
  }

  /** An action as a module or shell declares it. */
  export interface Action {
    description?: string;
    /** Its arguments, in order. */
    args?: readonly ActionArg[];
    /** The key it's bound to while the module runs, written as a bind's key in bento's config,
     * like `"Mod+V"`; a key of modifiers alone, like `"Mod"`, runs it when they're let go with
     * nothing pressed in between. It takes the key over from a bind in the config, the way an
     * engine's binds do, and a bind of its own in the config replaces it. */
    bind?: string;
    /** Whether the hotkey overlay lists the action while it's bound, by its description's first
     * sentence. For the few that someone new to the shell needs first; `false` if left out. */
    important?: boolean;
  }

  /** What a module or shell says about itself. */
  export interface Meta {
    /** Its settings, by name. */
    settings?: Record<string, Setting>;
    /** Its actions, by name, which no other module and none of bento's own has. */
    actions?: Record<string, Action>;
  }

  /** A size, as a setting of type `size` reads: a proportion of the working area, or pixels. */
  export type SizeValue = { proportion: number } | { fixed: number };

  /** A gradient, as a setting of type `gradient` reads and is written. */
  export interface GradientValue {
    from: string;
    to: string;
    angle?: number;
    relativeTo?: "node" | "view";
    in?: string;
  }

  type ScalarOf<T extends SettingType> = T extends "boolean"
    ? boolean
    : T extends "number"
      ? number
      : T extends "size"
        ? SizeValue | null
        : T extends "gradient"
          ? GradientValue | null
          : string;

  /** The value a setting reads as. */
  export type SettingValue<S extends Setting> = S["type"] extends "pins"
    ? Pin[]
    : S["type"] extends "record"
      ? RecordValue<NonNullable<S["fields"]>>[]
    : S["list"] extends true
      ? ScalarOf<S["type"]>[]
      : ScalarOf<S["type"]>;

  /** A record, as a setting of type `record` reads: its fields, by name, with their values. */
  export type RecordValue<F extends Record<string, Setting>> = {
    readonly [K in keyof F]: SettingValue<F[K]>;
  };

  /** The settings `M` declares, by name, with their values. */
  export type Settings<M extends Meta> = {
    readonly [K in keyof M["settings"]]: M["settings"][K] extends Setting
      ? SettingValue<M["settings"][K]>
      : never;
  };

  /** Hands bento what `meta` declares for the module `module` is, which is `import.meta`: its
   * settings and actions. Gives a store of the settings' values, which changes as the file does,
   * and what writes one to the file, as it's written there, like `"50%"` for a size; a setting
   * written as its default leaves the file. `setSetting` throws when it isn't written: a value
   * that doesn't fit, a file with an error, or a list whose value in the file has a mistake,
   * which reads as its default and would lose the rest. A module in place of bento's module of its
   * name has its settings. */
  export function useModule<M extends Meta>(
    module: ImportMeta,
    meta: M,
  ): {
    settings: Settings<M>;
    setSetting<K extends keyof M["settings"] & string>(setting: K, value: unknown): void;
  };

  export function log(...parts: unknown[]): void;

  /** Shows `component` apart from the shell's tree, for what a module shows by itself whichever
   * shell imports it, like a menu: its surfaces go on the outputs like the shell's. It stays until
   * the shell loads again, or what this gives is called. */
  export function mountApart(component: () => JSX.Element): () => void;

  // ---------------------------------------------------------------------------------------------
  // The data program
  //
  // Sound, networks, batteries, notifications and the like come from `bento-services`, a
  // program of its own next to bento, so that nothing it waits on ever holds up a frame.
  // ---------------------------------------------------------------------------------------------

  export interface AudioDevice {
    /** Its name in the sound server, which commands take. */
    name: string;
    /** The sound server's description of it. */
    label: string;
    /** A short name, like "Line Out", a monitor's or a headset's own name. */
    title: string;
    /** What it is, like "USB", "Bluetooth" or its sound card, to go under the title. */
    detail: string;
    /** Made by a program, like an effects app's, rather than being hardware. */
    virtual: boolean;
    icon: string;
    volume: number;
    muted: boolean;
    active: boolean;
  }

  /** An app's stream, playing on an output or recording from an input. An app that plays
   * several, like a browser, has one each. */
  export interface AudioStream {
    /** Its index in the sound server, which the stream commands take. */
    id: number;
    app: string;
    /** The app's icon, when it says. */
    icon: string | null;
    /** The app's program, to find its desktop entry by. */
    binary: string | null;
    /** What it plays or records, like a page's or a song's title. */
    title: string | null;
    /** The name of the device it's on. */
    device: string;
    /** From 0, 1 being 100%. */
    volume: number;
    muted: boolean;
    paused: boolean;
    /** Kept on its device, rather than following the default, as an app is once it's moved
     * there, until it's moved again. */
    kept: boolean;
    /** The app asked for its device itself, which wins again the next time it opens one. */
    own: boolean;
    /** The app said it can't be moved. */
    fixed: boolean;
  }

  /** An app, or a program that isn't one, using the screen, a microphone or a camera. */
  export interface PrivacyUse {
    /** What `privacy-stop` takes. */
    id: string;
    kind: "screen" | "microphone" | "camera";
    app: {
      /** Its desktop entry, without `.desktop`, or `null` for a program that isn't an app. */
      id: string | null;
      name: string;
      /** Its icon's name or a picture's path. */
      icon: string | null;
      pid: number | null;
    };
    /** What it uses: a monitor by its connector, with its model as the `detail`; a window by its
     * title, with its app's name; or a microphone or camera. */
    target: { type: "monitor" | "window" | "device"; name: string | null; detail: string | null };
    /** When it began, in seconds since 1970. */
    since: number;
    /** Whether the app is muted, and since when, and whether its microphone is. */
    muted: boolean;
    mutedSince: number | null;
    deviceMuted: boolean;
    /** What `privacy-stop` does: stops it, mutes the app, or ends its process, where there's no
     * other way; `null` when there's none, as when nobody knows what's behind it. */
    stop: "stop" | "mute" | "end" | null;
    /** Whether its process was asked to end, and still hasn't after a while. */
    refused: boolean;
  }

  /** The data program's state, by kind. */
  export interface Data {
    /** What's using the screen, the microphones and the cameras, in the order it began. */
    privacy: { uses: PrivacyUse[] };
    /** The default output's volume. */
    audio: { available: boolean; volume: number; muted: boolean };
    "audio-devices": {
      outputs: AudioDevice[];
      inputs: AudioDevice[];
      playing: AudioStream[];
      recording: AudioStream[];
      /** Whether streams can follow the default or be kept, which takes PipeWire's
       * `pw-metadata`. */
      canKeep: boolean;
    };
    /** Each output's own equalizer, by the output's name, which the data program runs. */
    equalizers: {
      /** Whether PipeWire's filter-chain is there to make them. */
      available: boolean;
      /** The bands' frequencies, in Hz. */
      bands: number[];
      /** The most a band boosts or cuts, in dB. */
      range: number;
      devices: Record<string, { on: boolean; preset: string; gains: number[]; title: string }>;
    };
    /** Outputs combined into one, which the data program makes and keeps. */
    combinations: {
      /** Whether PipeWire's combine-stream is there to make them. */
      available: boolean;
      /** Whether it keeps outputs in sync by itself; without, each output's delay does. */
      autoSync: boolean;
      /** Whether PipeWire's filter-chain is there, for the lows and highs and the delays. */
      filters: boolean;
      combinations: {
        id: string;
        name: string;
        /** The combined output's name in the sound server. */
        device: string;
        auto: boolean;
        members: {
          device: string;
          role: "same" | "front" | "back" | "lows" | "highs";
          /** In milliseconds, up to 500. */
          delay: number;
        }[];
      }[];
    };
    network: { connected: boolean; name: string | null; wifiStrength: number | null; icon: string };
    battery: { present: boolean; percentage: number; charging: boolean; icon: string };
    /** Each item's `icon` is an icon's name or a picture's path. */
    /** Apps' status icons. `id` is where one is on the bus, which commands take; `name` is the
     * app's own name for it, like `nm-applet`, which stays the same from one run to the next. */
    tray: {
      items: {
        id: string;
        name: string;
        title: string;
        icon: string | null;
        /** Whether it only has a menu, which a click opens. */
        menu: boolean;
        attention: boolean;
      }[];
    };
    wifi: {
      available: boolean;
      enabled: boolean;
      /** The network being joined, by its name. */
      joining: string | null;
      networks: { ssid: string; strength: number; secure: boolean; known: boolean; active: boolean }[];
    };
    bluetooth: {
      available: boolean;
      powered: boolean;
      discovering: boolean;
      devices: {
        path: string;
        name: string;
        icon: string | null;
        paired: boolean;
        connected: boolean;
        connecting: boolean;
      }[];
    };
    "power-profile": { available: boolean; active: string | null; profiles: string[] };
    media: {
      players: {
        id: string;
        name: string;
        icon: string | null;
        playing: boolean;
        title: string | null;
        artist: string | null;
        art: string | null;
        /** The cover's width over its height, to crop it to a shape of one's own. */
        artAspect: number | null;
        canNext: boolean;
        canPrevious: boolean;
        canPlay: boolean;
        /** Whether it can go to a place in what it plays, which then has a `length`. */
        canSeek: boolean;
        /** How far into what it plays it was at `at`, in seconds. Players don't say as it
         * moves: while playing, it's on by `rate` times the time since. */
        position: number;
        /** How long what it plays is, in seconds, if it says. */
        length: number | null;
        rate: number;
        /** When `position` was read, in milliseconds as `Date.now()` has it. */
        at: number;
        /** Its own volume, from 0, 1 being full; `null` when it can't be set. Some players,
         * Firefox among them, don't say when it's changed in the app itself. */
        volume: number | null;
        /** Whether it can bring its window to the front. */
        canRaise: boolean;
      }[];
    };
    clipboard: {
      available: boolean;
      /** The newest first. */
      entries: ({ id: number; kind: "text"; text: string } | { id: number; kind: "image"; image: string })[];
    };
    /** Whether files can be found, which takes `fd`. */
    "file-search": { available: boolean };
    /** Who the user is: their name, and their picture's path, if they have one. */
    user: { name: string; picture: string | null };
    /** What polkit asks someone to authenticate for, or `null` while it asks nothing. It asks
     * only while the shell says it has a prompt, with the `authentication-prompt` command. */
    authentication: { request: AuthenticationRequest | null };
    /** The files opened lately that are still there, the latest first, 20 at most, as apps
     * tell GTK. */
    recent: { files: RecentFile[] };
    /** The folders `folders` asked about that are there, in order. */
    folders: { folders: PlaceFolder[] };
    brightness: { displays: { id: string; label: string; value: number }[] };
    /** The keyboard's backlight, if it has one: how bright it is, from 0, off, to 1, and how many
     * levels it has besides off, often only a few. */
    "keyboard-backlight": { available: boolean; value: number; levels: number };
    theme: { dark: boolean };
    /** How the user's dates and times are written, which `dateText` and `weekStart` follow: the
     * locale's name, like `de_DE.UTF-8`, and the day weeks start on, from 0 for Sunday, or `null`
     * for the region's own. */
    formats: { locale: string; hour12: boolean; weekStart: number | null };
    weather:
      | { ok: false }
      | {
          ok: true;
          temperature: number;
          feels: number | null;
          humidity: number | null;
          wind: number | null;
          windUnit: string;
          unit: string;
          label: string;
          icon: string;
          days: { date: string; label: string; icon: string; min: number; max: number }[];
        };
  }

  /** Something an app needs admin rights for, as polkit and the system's login word it. */
  export interface AuthenticationRequest {
    id: number;
    /** What the app wants to do. */
    message: string;
    /** Which action it's for: the command `pkexec` runs, or else polkit's name of the action. */
    action: string;
    /** Who can give the rights. */
    users: AuthenticationUser[];
    /** Who's asked now, by their `id`. */
    user: string;
    /** What to type, hidden or not; or what to do instead, like touching the fingerprint reader;
     * or that it ended and can be tried again. `null` until the login says. */
    ask: { label: string; hidden: boolean } | { wait: string } | { retry: true } | null;
    /** What the login says about what it asks, like that the account is locked. */
    note: string | null;
    /** What went wrong last, like a wrong password. */
    error: string | null;
    /** Whether what was typed is being checked. */
    checking: boolean;
    /** Another one each time what was typed is done with, for the field to be emptied. */
    turn: number;
  }

  export interface AuthenticationUser {
    /** Their login, like `ada`. */
    id: string;
    name: string;
    /** Their picture's path, if they have one. */
    picture: string | null;
  }

  /** Answers what `authentication` asks with what's typed into `input`, which goes to polkit's
   * helper and nowhere else. */
  export function authenticate(input: InputNode): void;

  /** The data program's latest of `kind`, as a store, or `undefined` until it says. */
  export function data<K extends keyof Data>(kind: K): Data[K] | undefined;

  export interface Notification {
    id: number;
    app: string;
    /** An icon's name or a picture's path. */
    appIcon: string | null;
    summary: string;
    body: string;
    /** `[key, label]` pairs. */
    actions: [string, string][];
    /** 0 low, 1 normal, 2 critical. */
    urgency: 0 | 1 | 2;
    /** In milliseconds; -1 for the server's choice, 0 never. */
    timeout: number;
    image: string | null;
    transient: boolean;
  }

  /** The data program's events, which aren't state. The notifications showing are told again
   * as `"shown"` to a shell loaded again. `ready` is the data program starting, to tell it what
   * it's asked to do from then on, like where to fetch the weather. */
  export interface DataEvents {
    notification: ({ event: "shown" | "replaced" } & Notification) | { event: "closed"; id: number };
    "wifi-error": { ssid: string; message: string };
    "bluetooth-error": { message: string };
    ready: {};
    /** An app's menu for its status icon, as `tray-menu` asks for it: empty when it has none. */
    "tray-menu": { id: string; menu: TrayMenuItem[] };
    /** A key changed a display's brightness, or the keyboard's backlight, to `value`, from 0 to
     * 1, for an indicator to show it. What the shell sets itself isn't told. */
    "brightness-stepped": { id: string; label: string; value: number };
    "keyboard-backlight-stepped": { value: number };
    /** The system is in another time zone, like `Europe/Paris`. Clocks from `now` follow it. */
    "time-zone": { name: string };
    /** The files that the search `id` found, the best first, 50 at most. */
    files: { id: number; files: FoundFile[] };
  }

  /** A file or folder that a search found. */
  export interface FoundFile {
    path: string;
    name: string;
    /** The folder it's in, written with `~` for the home folder. */
    location: string;
    folder: boolean;
    /** Its kind's icon, by its name. */
    icon: string;
  }

  /** A file opened lately. */
  export interface RecentFile extends FoundFile {
    /** When, in UTC as ISO 8601. */
    opened: string;
  }

  /** A folder as a start menu shows it. */
  export interface PlaceFolder {
    /** As the setting writes it, like `"$XDG_DOCUMENTS_DIR"` or `"~/Projects"`. */
    written: string;
    path: string;
    /** Its own name, as the file manager shows it. */
    name: string;
    /** The standard folder's icon, the home folder's, or a plain folder's. */
    icon: string;
  }

  /** An item of an app's menu for its status icon, which `tray-menu-click` picks by its `id`. */
  export interface TrayMenuItem {
    id: number;
    label: string;
    enabled: boolean;
    toggle: "check" | "radio" | null;
    on: boolean;
    separator: boolean;
    children: TrayMenuItem[];
  }
  /** Listens to the data program's events. Listening inside a component, it stops when the
   * component goes. */
  export function onData<K extends keyof DataEvents>(kind: K, fn: (event: DataEvents[K]) => void): void;

  /** What the data program can be told to do. */
  export interface Commands {
    /** The default output's volume. */
    volume: { value: number };
    mute: { value: boolean };
    /** Makes a device the default. What follows the default goes there; apps kept on a device
     * stay. */
    device: { kind: "output" | "input"; name: string };
    "device-volume": { kind: "output" | "input"; name: string; value: number };
    "device-mute": { kind: "output" | "input"; name: string; value: boolean };
    "stream-volume": { kind: "output" | "input"; id: number; value: number };
    "stream-mute": { kind: "output" | "input"; id: number; value: boolean };
    /** Stops what `data("privacy")` has by its `id`, the way its `stop` says. A process is asked
     * to quit, or with `force`, for one that `refused`, ended at once. */
    "privacy-stop": { id: string; force?: boolean };
    /** Lets an app that was muted be heard again. */
    "privacy-unmute": { id: string };
    /** Moves an app's stream to a device, where it's kept from then on. */
    "stream-move": { kind: "output" | "input"; id: number; device: string };
    /** Makes an app's stream follow the default device again. */
    "stream-follow": { kind: "output" | "input"; id: number };
    /** Keeps an app's stream on the device it's on, even when the default changes. */
    "stream-keep": { kind: "output" | "input"; id: number };
    /** Makes a combination of outputs, or changes one, by its `id` (letters, digits and `-`).
     * What each of its outputs plays is the combination's volume times the output's own, the
     * ratio between them. A change of delays is made as it plays; any other starts it again. */
    "combine-set": { combination: Omit<Data["combinations"]["combinations"][number], "device"> };
    "combine-remove": { id: string };
    /** Sets an output's equalizer: on or off, and each band's gain in dB. Its gains change as it
     * plays; turning it on routes what plays on the output through it. `title` names it in other
     * mixers. */
    "eq-set": { device: string; title: string; on: boolean; preset: string; gains: number[] };
    /** Plays the sound of a notification that just came: the app's own, or bento's for its
     * urgency, and nothing for one that has none. It plays once, however often it's asked. */
    "notification-sound": { id: number };
    dismiss: { id: number };
    expire: { id: number };
    /** Does a notification's action; with `token`, bento hands the app an activation token, to
     * raise its window. */
    invoke: { id: number; key: string; token?: boolean };
    activate: { id: string };
    secondary: { id: string };
    /** Asks for an app's menu for its status icon, which comes as the `tray-menu` event. */
    "tray-menu": { id: string };
    /** Picks an item of an app's menu. */
    "tray-menu-click": { id: string; item: number };
    suspend: {};
    reboot: {};
    "power-off": {};
    brightness: { id: string; value: number };
    "brightness-refresh": {};
    /** Sets the keyboard's backlight, to the level nearest to `value`, or turns it off, or back on
     * as bright as it was. */
    "keyboard-backlight": { value: number } | { on: boolean };
    /** Looks for the keyboard's backlight and reads how bright it is again. */
    "keyboard-backlight-refresh": {};
    theme: { dark: boolean };
    weather: { latitude?: number; longitude?: number; fahrenheit?: boolean };
    "wifi-enable": { on: boolean };
    "wifi-scan": {};
    "wifi-join": { ssid: string; password?: string };
    "wifi-disconnect": {};
    "wifi-forget": { ssid: string };
    "bluetooth-power": { on: boolean };
    "bluetooth-scan": { on: boolean };
    "bluetooth-connect": { path: string };
    "bluetooth-disconnect": { path: string };
    "bluetooth-forget": { path: string };
    "power-profile": { name: string };
    media: { player: string; action: "PlayPause" | "Next" | "Previous" };
    /** Takes a player to `position` seconds into what it plays. */
    "media-position": { player: string; position: number };
    /** Sets a player's own volume. */
    "media-volume": { player: string; value: number };
    /** Asks a player to bring its window to the front. */
    "media-raise": { player: string };
    /** Says whether the shell has a password prompt, which makes bento what polkit asks through.
     * A shell loaded again says it again. */
    "authentication-prompt": { on: boolean };
    /** Asks someone else of those who can give the rights, by their `id`. */
    "authentication-user": { id: string };
    /** Starts over what ended by itself. */
    "authentication-retry": {};
    /** Refuses what's asked. */
    "authentication-cancel": {};
    /** Copies a clipboard entry again. */
    "clipboard-copy": { id: number };
    "clipboard-delete": { id: number };
    "clipboard-clear": {};
    /** Finds the files with all of the words of `query` in their names, but for those hidden or
     * ignored by git, which come as the `files` event with the same `id`: in `folders`, the home
     * folder unless it says, but for `excluded`, written with `~` for the home folder. A folder in
     * another is read with it, unless one left out is between them, and one both asked for and
     * left out is left out. One search runs at a time: another takes its place.
     * `bento:modules/files` does this. */
    "files-search": { id: number; query: string; folders?: string[]; excluded?: string[] };
    "files-stop": { id: number };
    /** Opens a file with its app, and a folder in the file manager; with `token`, bento hands the
     * app an activation token, to raise its window. */
    "files-open": { path: string; token?: boolean };
    /** Shows a file in its folder, in the file manager. */
    "files-show": { path: string; token?: boolean };
    /** Asks which of `folders`, written as folder settings write them, are there, with their
     * names and icons, which come as the `folders` state. */
    folders: { folders: string[] };
  }
  export function command<K extends keyof Commands>(cmd: K, fields: Commands[K]): void;

  // Solid's control flow, which compiled JSX brings in from bento itself.
  export { For, Show, Switch, Match, Repeat, Errored, Loading, Reveal } from "solid-js";

  export namespace JSX {
    type Element = SolidElement;
  }
}

declare module "bento/jsx-runtime" {
  import type { Element as SolidElement } from "solid-js";
  import type { BoxProps, TextProps, ImageProps, InputProps, CopyProps } from "bento";

  export namespace JSX {
    type Element = SolidElement;
    interface ElementChildrenAttribute {
      children: {};
    }
    interface IntrinsicElements {
      /** A flex box: what holds things, and any shape. */
      box: BoxProps;
      /** One run of text, with the text styles it inherits. */
      text: TextProps;
      /** An icon or a picture. */
      image: ImageProps;
      /** A text field: bento keeps what's typed, its caret and selection. */
      input: InputProps;
      /** A live copy of a window, as for previews and switchers. */
      copy: CopyProps;
    }
  }
}

declare module "bento:modules/*";
declare module "bento:shells/*";
