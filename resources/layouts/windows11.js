// A desktop engine: overlapping windows that snap to halves and quarters, the way Windows 11
// manages windows.
//
// Every window floats. It opens at the size it asks for, centred in the working area, a step
// down and to the right of a window already there, and stays where it's put. Focusing a window
// raises it. A dragged window follows the pointer, the engine placing it on every move, and a
// snapped or maximized one gets its own size back as it starts moving. Dropping a window at the
// left or right edge of the screen snaps it to that half, at a corner to that quarter, and at the
// top edge maximizes it; Mod and the arrows do the same from the keyboard. Windows snapped side
// by side share their edge: resizing one across it resizes the others along it. After a window
// snaps, Snap Assist offers the other windows to fill the space left. Alt+Tab switches windows,
// most recently used first, and windows can be minimized.
//
// Windows group as tabs, like the tabs of the early Windows 10 builds' Sets: a window dropped on
// the top band of another, or on its group's tab strip, joins it as a tab; over such a place,
// the dragged window shrinks to a thumbnail under the pointer, so that where it would go shows. A
// group shares one frame: the tab strip at its top, and its active window under it, with the
// others hidden there. A tab's press makes its window active, and dragging a tab pulls its window
// out of the group. Dragging the strip, or the active window by its own title bar, takes the
// whole group along. Which windows are grouped is bento's, so groups made by bento's own group
// actions show as tabs too.
//
// The engine keeps, for each window:
// - `free`, the rect it has when it's neither snapped nor maximized, which it goes back to;
// - `zone`, where it's snapped, as fractions of the working area: `{ x: 0, y: 0, w: 0.5, h: 1 }`
//   is the left half, or null;
// - `minimized`, whether it's hidden.
// Maximized and fullscreen are the window's mode, so a snapped window that's maximized goes back
// to its zone. The state lives in each window's data, so it survives reloads.
//
// bento's floating layer is off, since every window is free here: dialogs come as
// `floatrequest` and are centred over their parent.
//
// Coordinates: the camera stays at the canvas origin with no zoom, so canvas coordinates are view
// coordinates.
//
// What's drawn (the snap preview, Snap Assist, the window switcher and the layouts picker) goes
// in one layer per workspace, kept above the windows. The switcher's thumbnails are live copies of
// the windows, which stay where they are behind it. Snap Assist's are the windows themselves:
// their nodes move into what's drawn, scaled down, and the one picked grows from its thumbnail
// into its zone, while the others go back to their places.

export const meta = {
    api: 2,
    name: "windows11",
    description: "Overlapping windows that snap to halves and quarters, like Windows 11.",
    // Every window is free, so there's no second layer for floating ones.
    floating: false,
    minimize: true,
    // Windows move with the pointer from the first pixel, and the view never scrolls.
    freeDrag: true,
    actions: {
        "snap-left": {
            description:
                "Snap the focused window to the left half. From the right half it goes back to its own size, and from the left half to the monitor on the left.",
            bind: "Mod+Left",
            important: true,
        },
        "snap-right": {
            description:
                "Snap the focused window to the right half. From the left half it goes back to its own size, and from the right half to the monitor on the right.",
            bind: "Mod+Right",
            important: true,
        },
        "snap-up": {
            description:
                "Maximize the focused window, or snap it from a half to the top quarter of that side.",
            bind: "Mod+Up",
            important: true,
        },
        "snap-down": {
            description:
                "Restore a maximized window, snap a half to its bottom quarter, or minimize the focused window.",
            bind: "Mod+Down",
            important: true,
        },
        "switch-windows": {
            description:
                "Switch between the workspace's windows, most recently used first. Letting go of the keys held picks the highlighted one.",
            bind: "Alt+Tab",
        },
        "switch-windows-back": {
            description: "Switch between the workspace's windows, from the least recently used.",
            bind: "Alt+Shift+Tab",
        },
        "show-layouts": {
            description: "Show the snap layouts, to snap the focused window into a zone of one.",
            bind: "Mod+Z",
        },
        minimize: { description: "Minimize the focused window." },
        "show-desktop": {
            description: "Minimize every window on the workspace, or bring them back.",
            bind: "Mod+Comma",
        },
        "move-to-monitor-left": {
            description: "Move the focused window to the monitor on the left, keeping its place.",
        },
        "move-to-monitor-right": {
            description: "Move the focused window to the monitor on the right, keeping its place.",
        },
    },
    settings: {
        "snap-assist": {
            type: "boolean",
            page: "engine",
            default: true,
            description: "After a window snaps, offer the other windows to fill the space left.",
        },
        "edge-snap": {
            type: "boolean",
            page: "engine",
            default: true,
            description: "Snap windows dragged to the edges and corners of the screen.",
        },
    },
};

// Zones, as fractions of the working area.
const LEFT = { x: 0, y: 0, w: 0.5, h: 1 };
const RIGHT = { x: 0.5, y: 0, w: 0.5, h: 1 };
const TOP_LEFT = { x: 0, y: 0, w: 0.5, h: 0.5 };
const TOP_RIGHT = { x: 0.5, y: 0, w: 0.5, h: 0.5 };
const BOTTOM_LEFT = { x: 0, y: 0.5, w: 0.5, h: 0.5 };
const BOTTOM_RIGHT = { x: 0.5, y: 0.5, w: 0.5, h: 0.5 };
/** The drop target of the top edge, which maximizes. */
const MAXIMIZE = "maximize";

/** The layouts that `show-layouts` offers, each a list of zones. */
const LAYOUTS = [
    [LEFT, RIGHT],
    [
        { x: 0, y: 0, w: 2 / 3, h: 1 },
        { x: 2 / 3, y: 0, w: 1 / 3, h: 1 },
    ],
    [
        { x: 0, y: 0, w: 1 / 3, h: 1 },
        { x: 1 / 3, y: 0, w: 1 / 3, h: 1 },
        { x: 2 / 3, y: 0, w: 1 / 3, h: 1 },
    ],
    [TOP_LEFT, TOP_RIGHT, BOTTOM_LEFT, BOTTOM_RIGHT],
];

/** How close to an edge of the working area the pointer snaps a dragged window. */
const EDGE_REACH = 24;
/** How far along an edge from a corner the pointer snaps to that quarter. */
const CORNER_REACH = 120;
/** How far down and right a new window opens from one already at its place. */
const CASCADE_STEP = 32;
/** Smallest snapped window, in logical pixels, when resizing across a shared edge. */
const MIN_SNAPPED = 160;
/** Tolerance for comparing fractions of the working area. */
const EPSILON = 1e-3;

// Looks: soft, neutral and translucent, readable on light and dark wallpapers.
const PANEL = "#202020e0";
const PANEL_EDGE = "#ffffff1f";
const HIGHLIGHT = "#ffffff1f";
const HIGHLIGHT_EDGE = "#ffffffb3";
const TEXT = "#ffffffe6";
const FONT = "sans 13";
const PREVIEW = "#c8c8c84d";
const PREVIEW_EDGE = "#ffffff8c";
const ZONE = "#ffffff33";
const ZONE_PICKED = "#ffffffbf";
const RADIUS = 12;
/** How tall a group's tab strip is, at the top of its frame. */
const STRIP = 36;
/** How far down from a window's top a dragged window joins it as a tab when it's dropped. */
const BAND = 40;
const TAB_MAX = 240;
const TAB_GAP = 4;
const TAB_INSET = 4;
const ICON = 16;
const TAB_TEXT = 18;
const TAB_DIM = "#ffffff99";
/** An inactive tab under the pointer. */
const TAB_HOVER = "#ffffff12";
/** How large a tab's close button is. */
const TAB_CLOSE = 20;
/** How long the pointer rests on a tab before its window's preview shows, in ms. */
const PREVIEW_DELAY = 1000;
/** The largest a tab's window is drawn in its preview. */
const TAB_PREVIEW = { w: 320, h: 200 };
/** About how wide a button's glyph is drawn. */
const GLYPH = 10;
/** What a group's buttons show; close ungroups. */
const BUTTONS = { minimize: "\u2013", maximize: "\u25a1", restore: "\u2750", close: "\u2715" };
/** How what's drawn moves and fades: quickly, without overshooting. */
const MOTION = { duration: 180, curve: "ease-out-cubic" };
/**
 * Window nodes turn into thumbnails with `MOTION`. Without a `rect` transition, they move and
 * resize with bento's own animations.
 */
const WINDOW_TRANSITIONS = { transform: MOTION };
const IDENTITY = { scale: 1, x: 0, y: 0 };
/** The largest a dragged window is drawn over a place where dropping it groups it. */
const DRAG_THUMB = { w: 240, h: 160 };

// Sizes of what's drawn.
const OUTER = 16;
const PAD = 10;
const CARD_GAP = 12;
const TITLE = 22;
/** The corners of a copied window in the switcher, smaller than its card's, which it sits in. */
const THUMB_RADIUS = 6;

const clamp = (value, min, max) => Math.min(Math.max(value, min), max);
const near = (a, b) => Math.abs(a - b) < EPSILON;
const isRect = (r) =>
    r !== null && typeof r === "object" && [r.x, r.y, r.w, r.h].every(Number.isFinite);
const grow = (r, by) => ({ x: r.x - by, y: r.y - by, w: r.w + 2 * by, h: r.h + 2 * by });

/**
 * A point `v` along a length `from`, at the same place along a length `to`: in proportion when
 * it's on it, and as far past the edge when it's off it.
 */
const rescale = (v, from, to) => {
    if (v < 0) return v;
    if (v > from) return to + (v - from);
    return (v * to) / Math.max(1, from);
};

/** The smallest rect around all of `rects`. */
const union = (rects) => {
    const x = Math.min(...rects.map((r) => r.x));
    const y = Math.min(...rects.map((r) => r.y));
    const right = Math.max(...rects.map((r) => r.x + r.w));
    const bottom = Math.max(...rects.map((r) => r.y + r.h));
    return { x, y, w: right - x, h: bottom - y };
};

/** The same zone on the other side, left to right. */
const mirror = (z) => ({ ...z, x: 1 - z.x - z.w });

export default function create(bento) {
    /** Per window id: `{ free, zone, minimized, maximized }`. */
    const states = new Map();
    /** Window ids, most recently focused first. */
    const recent = [];
    /** Per workspace id: the windows `show-desktop` hid, and the one that had focus. */
    const desktops = new Map();
    /** Per workspace id: the layer for what's drawn, above the windows. */
    const layers = new Map();
    /** Per workspace id: the snap preview while a window is dragged, and the timer removing it. */
    const previews = new Map();
    /** Per workspace id: where its camera was when the engine started, for adopted windows. */
    const cameraShift = new Map();
    /** What's shown and has the keyboard: the switcher, Snap Assist or the layouts picker. */
    let ui = null;
    /** The resize going on: the window, and at its start its rect and the snapped zones. */
    let resizing = null;
    /** Per group id: its tab strip, drawn above its active window. */
    const strips = new Map();
    /** Per group id: its windows' ids as last shown, to show them again when it's gone. */
    const members = new Map();
    /** The window whose tab was last pressed, which a drag then pulls out of its group. */
    let pulled = null;
    /**
     * The window being dragged: `{ id, offset, size, from, free, pointer, thumb }`, where the
     * pointer holds it, its size meanwhile, the workspace and own place it had when the drag
     * started, the pointer's last position on a workspace or null away from them, and whether
     * it's drawn as a thumbnail.
     */
    let drag = null;

    const saved = bento.savedState;
    if (saved !== null && typeof saved === "object") {
        if (Array.isArray(saved.recent)) recent.push(...saved.recent.filter(Number.isInteger));
        for (const [id, desktop] of saved.desktops ?? []) desktops.set(id, desktop);
    }

    // ---------------------------------------------------------------------------------------------
    // State
    // ---------------------------------------------------------------------------------------------

    function stateOf(win) {
        let s = states.get(win.id);
        if (s === undefined) {
            const data = win.data ?? {};
            s = {
                free: isRect(data.free) ? { ...data.free } : null,
                zone: isRect(data.zone) ? { ...data.zone } : null,
                minimized: data.minimized === true,
                // Maximized under fullscreen, to go back to when it leaves fullscreen.
                maximized: data.maximized === true,
            };
            states.set(win.id, s);
        }
        return s;
    }

    function save(win) {
        const s = stateOf(win);
        win.setData({ free: s.free, zone: s.zone, minimized: s.minimized, maximized: s.maximized });
        bento.stateChanged();
        // The rest of its group follow the active window.
        if (inGroup(win) && win.group.active === win) present(win.group);
    }

    /** Snapped to a zone and shown there: not maximized, fullscreen or minimized. */
    function isSnapped(win) {
        return stateOf(win).zone !== null && win.mode === "normal" && win.visible;
    }

    function isFree(win) {
        return stateOf(win).zone === null && win.mode === "normal";
    }

    function touch(win) {
        const at = recent.indexOf(win.id);
        if (at !== -1) recent.splice(at, 1);
        recent.unshift(win.id);
        bento.stateChanged();
    }

    function forget(win) {
        const at = recent.indexOf(win.id);
        if (at !== -1) recent.splice(at, 1);
        states.delete(win.id);
        for (const desktop of desktops.values()) {
            desktop.ids = desktop.ids.filter((id) => id !== win.id);
        }
    }

    /** A workspace's windows, most recently used first. */
    function byRecent(ws) {
        const rank = (win) => {
            const at = recent.indexOf(win.id);
            return at === -1 ? Infinity : at;
        };
        // Windows that were never focused come after, the topmost first.
        const windows = ws.windows.slice().reverse();
        return windows.sort((a, b) => rank(a) - rank(b));
    }

    // ---------------------------------------------------------------------------------------------
    // Geometry
    // ---------------------------------------------------------------------------------------------

    /** The part of the working area that zones divide, so that gaps go around each zone. */
    function snapSpan(ws) {
        const a = ws.tilingArea;
        const g = ws.config.gaps;
        return { x: a.x + g / 2, y: a.y + g / 2, w: Math.max(1, a.w - g), h: Math.max(1, a.h - g) };
    }

    function zoneRect(ws, zone) {
        const s = snapSpan(ws);
        const g = ws.config.gaps / 2;
        const m = ws.monitor;
        const left = m.round(s.x + zone.x * s.w + g);
        const right = m.round(s.x + (zone.x + zone.w) * s.w - g);
        const top = m.round(s.y + zone.y * s.h + g);
        const bottom = m.round(s.y + (zone.y + zone.h) * s.h - g);
        return { x: left, y: top, w: Math.max(1, right - left), h: Math.max(1, bottom - top) };
    }

    /** The frame a window has, from its mode and state: with its group's tab strip, if any. */
    function frameRect(win) {
        const ws = win.workspace;
        const s = stateOf(win);
        if (win.mode === "fullscreen") return { x: 0, y: 0, ...ws.monitor.size };
        if (win.mode === "maximized") return { ...ws.monitor.workingArea };
        if (s.zone !== null) return zoneRect(ws, s.zone);
        return s.free;
    }

    /** Where a window goes: its frame, with room for the tab strip above when it's in a group. */
    function targetRect(win) {
        const frame = frameRect(win);
        if (frame === null || !inGroup(win) || win.mode === "fullscreen") return frame;
        return contentUnderStrip(win, frame);
    }

    /**
     * A window's place under a tab strip: a free window stays as it is, the strip above it, down
     * only as far as the strip needs to fit in the working area; a snapped or maximized one
     * keeps its zone, the strip at the zone's top.
     */
    function contentUnderStrip(win, frame) {
        if (win.mode === "normal" && stateOf(win).zone === null) {
            const top = win.workspace.tilingArea.y + STRIP;
            return { ...frame, y: Math.max(frame.y, top) };
        }
        return { x: frame.x, y: frame.y + STRIP, w: frame.w, h: Math.max(1, frame.h - STRIP) };
    }

    function apply(win, opts) {
        const rect = targetRect(win);
        if (rect !== null) win.place(rect, opts);
    }

    /** The size a window opens at when it doesn't say. */
    function defaultSize(ws) {
        const a = ws.tilingArea;
        return { w: Math.round(a.w * 0.6), h: Math.round(a.h * 0.7) };
    }

    /** `size`, made to fit the working area with a gap around it. */
    function fitSize(ws, size) {
        const a = ws.tilingArea;
        const g = ws.config.gaps;
        return {
            w: Math.max(1, Math.min(size.w, a.w - 2 * g)),
            h: Math.max(1, Math.min(size.h, a.h - 2 * g)),
        };
    }

    /** Keeps a free rect's top edge in the working area and part of it on screen. */
    function reachable(ws, rect) {
        const a = ws.tilingArea;
        const m = ws.monitor;
        const keep = Math.min(rect.w, 64);
        return {
            x: m.round(clamp(rect.x, a.x - rect.w + keep, a.x + a.w - keep)),
            y: m.round(clamp(rect.y, a.y, Math.max(a.y, a.y + a.h - 48))),
            w: rect.w,
            h: rect.h,
        };
    }

    /**
     * A rect of `size` centred in the working area, a step down and to the right of each free
     * window already at that place, starting again from the top left when it runs out of room.
     */
    function cascade(ws, size, except) {
        const a = ws.tilingArea;
        const g = ws.config.gaps;
        const m = ws.monitor;
        const { w, h } = fitSize(ws, size);
        const taken = (at) =>
            ws.windows.some(
                (other) =>
                    other !== except &&
                    other.visible &&
                    other.rect !== null &&
                    isFree(other) &&
                    Math.abs(other.rect.x - at.x) < 1 &&
                    Math.abs(other.rect.y - at.y) < 1,
            );
        let at = { x: m.round(a.x + (a.w - w) / 2), y: m.round(a.y + (a.h - h) / 2) };
        for (let i = 0; i < 64 && taken(at); i++) {
            at = { x: at.x + CASCADE_STEP, y: at.y + CASCADE_STEP };
            if (at.x + w > a.x + a.w - g || at.y + h > a.y + a.h - g) {
                at = { x: a.x + g, y: a.y + g };
            }
        }
        return { ...at, w, h };
    }

    /** A rect of `size` centred over `parent`, kept on screen. */
    function centredOver(parent, size) {
        const ws = parent.workspace;
        const p = parent.rect ?? targetRect(parent);
        const { w, h } = fitSize(ws, size);
        const a = ws.tilingArea;
        const m = ws.monitor;
        return {
            x: m.round(clamp(p.x + (p.w - w) / 2, a.x, a.x + a.w - w)),
            y: m.round(clamp(p.y + (p.h - h) / 2, a.y, a.y + a.h - h)),
            w,
            h,
        };
    }

    /** A free rect on `from`, at the same place relative to the working area on `to`. */
    function mapRect(rect, from, to) {
        const fa = from.tilingArea;
        const ta = to.tilingArea;
        const size = fitSize(to, rect);
        return reachable(to, {
            x: ta.x + ((rect.x - fa.x) * ta.w) / Math.max(1, fa.w),
            y: ta.y + ((rect.y - fa.y) * ta.h) / Math.max(1, fa.h),
            ...size,
        });
    }

    /** What a window dropped with the pointer at `p` snaps to: a zone, `MAXIMIZE`, or null. */
    function dropTarget(ws, p) {
        if (!ws.settings["edge-snap"]) return null;
        const a = ws.monitor.workingArea;
        const nearTop = p.y < a.y + CORNER_REACH;
        const nearBottom = p.y > a.y + a.h - CORNER_REACH;
        const nearLeft = p.x < a.x + CORNER_REACH;
        const nearRight = p.x > a.x + a.w - CORNER_REACH;
        if (p.x < a.x + EDGE_REACH) {
            return nearTop ? TOP_LEFT : nearBottom ? BOTTOM_LEFT : LEFT;
        }
        if (p.x > a.x + a.w - EDGE_REACH) {
            return nearTop ? TOP_RIGHT : nearBottom ? BOTTOM_RIGHT : RIGHT;
        }
        if (p.y < a.y + EDGE_REACH) {
            return nearLeft ? TOP_LEFT : nearRight ? TOP_RIGHT : MAXIMIZE;
        }
        if (p.y > a.y + a.h - EDGE_REACH) {
            return nearLeft ? BOTTOM_LEFT : nearRight ? BOTTOM_RIGHT : null;
        }
        return null;
    }

    /**
     * The largest part of the working area that no snapped window covers, as a zone, or null.
     * Between parts of the same size, the taller one: the column beside a quarter rather than the
     * row below it.
     */
    function freeZone(ws) {
        const zones = ws.windows.filter(isSnapped).map((win) => stateOf(win).zone);
        const lines = (start, size) => {
            const all = [0, 1, ...zones.flatMap((z) => [z[start], z[start] + z[size]])];
            const sorted = all.map((v) => clamp(v, 0, 1)).sort((a, b) => a - b);
            return sorted.filter((v, i) => i === 0 || !near(v, sorted[i - 1]));
        };
        const xs = lines("x", "w");
        const ys = lines("y", "h");
        const covered = (x, y) =>
            zones.some((z) => z.x < x && x < z.x + z.w && z.y < y && y < z.y + z.h);
        const free = (i0, i1, j0, j1) => {
            for (let i = i0; i < i1; i++) {
                for (let j = j0; j < j1; j++) {
                    if (covered((xs[i] + xs[i + 1]) / 2, (ys[j] + ys[j + 1]) / 2)) return false;
                }
            }
            return true;
        };
        let best = null;
        for (let i0 = 0; i0 < xs.length - 1; i0++) {
            for (let i1 = i0 + 1; i1 < xs.length; i1++) {
                for (let j0 = 0; j0 < ys.length - 1; j0++) {
                    for (let j1 = j0 + 1; j1 < ys.length; j1++) {
                        if (!free(i0, i1, j0, j1)) continue;
                        const z = { x: xs[i0], y: ys[j0], w: xs[i1] - xs[i0], h: ys[j1] - ys[j0] };
                        const area = z.w * z.h;
                        const bestArea = best === null ? 0 : best.w * best.h;
                        if (area > bestArea + EPSILON || (near(area, bestArea) && z.h > best.h)) {
                            best = z;
                        }
                    }
                }
            }
        }
        // A sliver isn't worth offering windows for.
        return best !== null && best.w * best.h >= 0.1 ? best : null;
    }

    // ---------------------------------------------------------------------------------------------
    // Workspaces and what's drawn on them
    // ---------------------------------------------------------------------------------------------

    const tracked = new Set();

    function track(ws) {
        if (tracked.has(ws.id)) return;
        tracked.add(ws.id);
        const camera = ws.camera;
        cameraShift.set(ws.id, { x: camera.x, y: camera.y });
        if (camera.x !== 0 || camera.y !== 0 || camera.zoom !== 1) {
            camera.move({ x: 0, y: 0, zoom: 1 }, { animate: false });
        }
        ws.addEventListener("change", () => ws.windows.forEach((win) => apply(win)));
        ws.addEventListener("remove", () => {
            if (ui !== null && ui.ws === ws) closeUi();
            tracked.delete(ws.id);
            layers.delete(ws.id);
            previews.delete(ws.id);
            desktops.delete(ws.id);
            cameraShift.delete(ws.id);
        });
    }

    function layerOf(ws) {
        let layer = layers.get(ws.id);
        if (layer === undefined) {
            layer = bento.createNode("box");
            layers.set(ws.id, layer);
        }
        if (ws.tree.children.at(-1) !== layer) ws.tree.append(layer);
        return layer;
    }

    /** Keeps what's drawn above windows that were raised or opened since. */
    function raiseLayer(ws) {
        const layer = layers.get(ws.id);
        if (layer !== undefined && ws.tree.children.at(-1) !== layer) ws.tree.append(layer);
    }

    /**
     * Draws a window above everything on its workspace, what's drawn too, with its group's strip,
     * unless it's shown as a thumbnail in what's drawn. Returns whether it did.
     */
    function lift(win) {
        if (win.node.parent !== win.workspace.tree) return false;
        win.raise();
        const strip = inGroup(win) ? strips.get(win.group.id) : undefined;
        if (strip !== undefined && win.group.active === win) placeStrip(win, strip);
        return true;
    }

    /** Draws a window above the others, under what's drawn, unless it's shown as a thumbnail. */
    function raise(win) {
        if (lift(win)) raiseLayer(win.workspace);
    }

    /** Draws the snap preview at `rect`, growing from `from` when it wasn't showing. */
    function showPreview(ws, rect, from) {
        let preview = previews.get(ws.id);
        if (preview?.timer != null) {
            bento.clearTimeout(preview.timer);
            preview.timer = null;
        }
        if (preview === undefined || preview.node.parent === null) {
            const node = bento.createNode("box", {
                rect,
                opacity: 1,
                cornerRadius: RADIUS,
                background: PREVIEW,
                border: { width: 1, color: PREVIEW_EDGE },
                transitions: { rect: MOTION, opacity: MOTION },
                enter: { opacity: 0, rect: from ?? rect },
            });
            preview = { node, timer: null };
            previews.set(ws.id, preview);
            layerOf(ws).append(node);
        } else {
            preview.node.set({ rect, opacity: 1 });
        }
    }

    /** Fades the snap preview out, and takes it away once it has. */
    function hidePreview(ws) {
        const preview = previews.get(ws.id);
        if (preview === undefined || preview.node.parent === null || preview.timer !== null) {
            return;
        }
        preview.node.set({ opacity: 0 });
        preview.timer = bento.setTimeout(() => {
            preview.timer = null;
            preview.node.remove();
        }, MOTION.duration);
    }

    /**
     * Shows where a window dragged with the pointer at `p` goes if it's dropped: the zone it snaps
     * to, or the strip of the window it joins as a tab, over which it's a thumbnail.
     */
    function dragOver(ws, win, p) {
        const target = dropTarget(ws, p);
        // Over another window's top band, a strip where its tabs would be.
        const joining = target === null ? groupTarget(ws, p, win) : null;
        shrink(win, joining !== null);
        if (target !== null) {
            const rect = target === MAXIMIZE ? { ...ws.monitor.workingArea } : zoneRect(ws, target);
            showPreview(ws, rect, win.rect);
        } else if (joining !== null) {
            showPreview(ws, stripRect(joining), win.rect);
        } else {
            hidePreview(ws);
        }
    }

    /** Draws the dragged window as a thumbnail centred on the pointer, or at its size again. */
    function shrink(win, on) {
        if (drag.thumb === on) return;
        drag.thumb = on;
        win.node.set({ transitions: WINDOW_TRANSITIONS, transform: dragTransform(win) });
        if (inGroup(win) && win.group.active === win) {
            strips.get(win.group.id)?.set({ transform: dragTransform(win, true) });
        }
    }

    /**
     * How the dragged window is drawn: as a thumbnail, scaled down around its middle and moved
     * from there to the pointer, or as it is. With `strip`, for its group's strip right above it,
     * which scales around its own middle and so goes down with the window's top.
     */
    function dragTransform(win, strip = false) {
        if (drag?.id !== win.id || !drag.thumb) return IDENTITY;
        const { offset, size } = drag;
        const scale = Math.min(1, DRAG_THUMB.w / size.w, DRAG_THUMB.h / size.h);
        const t = { scale, x: offset.x - size.w / 2, y: offset.y - size.h / 2 };
        if (strip) t.y += ((1 - scale) * (size.h + STRIP)) / 2;
        return t;
    }

    // ---------------------------------------------------------------------------------------------
    // Focus, raising and minimizing
    // ---------------------------------------------------------------------------------------------

    /** Focuses a window and raises it, bringing it back first if it's minimized. */
    function activate(win) {
        // A tab comes to the front of its group.
        if (inGroup(win) && win.group.active !== win) {
            win.group.activate(win);
            present(win.group);
        }
        if (stateOf(win).minimized || !win.visible) unminimize(win);
        win.focus();
        raise(win);
    }

    /** Focuses the most recently used shown window of a workspace other than `except`. */
    function focusNext(ws, except = null) {
        const next = byRecent(ws).find((win) => win !== except && win.visible);
        if (next !== undefined) {
            next.focus();
            raise(next);
        }
    }

    function hide(win) {
        const s = stateOf(win);
        s.minimized = true;
        win.setVisible(false);
        save(win);
    }

    function minimize(win) {
        closeUiOn(win.workspace);
        if (!win.visible) return;
        hide(win);
        const ws = win.workspace;
        if (ws.focused === win) focusNext(ws, win);
    }

    function unminimize(win) {
        const s = stateOf(win);
        s.minimized = false;
        win.setVisible(true);
        save(win);
    }

    /**
     * Minimizes every shown window of a workspace, or with none shown brings back the ones it
     * hid, with the focus where it was.
     */
    function showDesktop(ws) {
        const shown = ws.windows.filter((win) => win.visible);
        const before = desktops.get(ws.id);
        if (shown.length > 0) {
            // Windows still hidden from the last time come back together with these.
            const still = (before?.ids ?? []).filter((id) => {
                const win = bento.window(id);
                return win !== null && win.workspace === ws && !win.visible;
            });
            desktops.set(ws.id, {
                ids: [...still, ...shown.map((win) => win.id)],
                focused: ws.focused?.id ?? before?.focused ?? null,
            });
            shown.forEach(hide);
        } else if (before !== undefined) {
            desktops.delete(ws.id);
            // In the order they're stacked in, so they come back stacked the same.
            const ids = new Set(before.ids);
            const back = ws.windows.filter((win) => ids.has(win.id));
            back.forEach(unminimize);
            const focused = back.find((win) => win.id === before.focused) ?? back.at(-1);
            if (focused !== undefined) activate(focused);
        }
        bento.stateChanged();
    }

    // ---------------------------------------------------------------------------------------------
    // Snapping
    // ---------------------------------------------------------------------------------------------

    function snapTo(win, zone) {
        const s = stateOf(win);
        s.zone = { ...zone };
        if (win.mode !== "normal") win.setMode("normal");
        if (s.minimized || !win.visible) unminimize(win);
        apply(win);
        save(win);
    }

    /** Takes a window out of its zone and maximized mode, back to its own size and place. */
    function restore(win) {
        const s = stateOf(win);
        s.zone = null;
        if (win.mode !== "normal") win.setMode("normal");
        if (s.free === null) s.free = cascade(win.workspace, win.size, win);
        apply(win);
        save(win);
    }

    function maximize(win) {
        win.setMode("maximized");
        apply(win);
        save(win);
    }

    /**
     * Moves a window to the active workspace of the monitor on `side`, at the same place there: in
     * the same zone seen from that side, or at the same spot. Returns false without one.
     */
    function moveToMonitor(win, side, { mirrored = false } = {}) {
        const from = win.workspace;
        const monitor = from.monitor[side];
        if (monitor === null) return false;
        const to = monitor.activeWorkspace;
        track(to);
        const s = stateOf(win);
        if (s.zone !== null && mirrored) s.zone = mirror(s.zone);
        if (s.free !== null) s.free = mapRect(s.free, from, to);
        win.moveTo(to);
        apply(win);
        save(win);
        win.focus();
        raise(win);
        monitor.focus();
        focusNext(from);
        return true;
    }

    /**
     * `snap-left` and `snap-right`: a free or maximized window snaps to that half; from the
     * other side it goes back to its own size, and from that side it goes on to the monitor
     * there. A quarter goes to the quarter beside it.
     */
    function snapSide(win, side) {
        const s = stateOf(win);
        const toward = side === "left" ? LEFT : RIGHT;
        if (win.mode === "maximized" || s.zone === null) {
            snapTo(win, toward);
            offerAssist(win);
            return;
        }
        const z = s.zone;
        const atLeft = near(z.x, 0);
        const atRight = near(z.x + z.w, 1);
        const atNear = side === "left" ? atLeft : atRight;
        const atFar = side === "left" ? atRight : atLeft;
        if (atNear && !atFar) {
            moveToMonitor(win, side, { mirrored: true });
        } else if (atFar && !atNear) {
            if (near(z.w, 0.5) && z.h < 1 - EPSILON) {
                snapTo(win, mirror(z));
                offerAssist(win);
            } else {
                restore(win);
            }
        } else {
            snapTo(win, toward);
            offerAssist(win);
        }
    }

    /**
     * `snap-up`: a column goes to its top part, a bottom part back to the column, and anything
     * else is maximized.
     */
    function snapUp(win) {
        const z = stateOf(win).zone;
        if (win.mode === "maximized") return;
        if (z === null) {
            maximize(win);
        } else if (near(z.y, 0) && near(z.h, 1)) {
            snapTo(win, { ...z, h: 0.5 });
            offerAssist(win);
        } else if (z.y > EPSILON && near(z.y + z.h, 1)) {
            snapTo(win, { ...z, y: 0, h: 1 });
        } else {
            maximize(win);
        }
    }

    /**
     * `snap-down`: a maximized window is restored, a column goes to its bottom part, a top part
     * back to the column, and anything else is minimized.
     */
    function snapDown(win) {
        const z = stateOf(win).zone;
        if (win.mode === "maximized") {
            win.setMode("normal");
            apply(win);
            save(win);
        } else if (z !== null && near(z.y, 0) && near(z.h, 1)) {
            snapTo(win, { ...z, y: 0.5, h: 0.5 });
            offerAssist(win);
        } else if (z !== null && near(z.y, 0) && z.h < 1 - EPSILON) {
            snapTo(win, { ...z, y: 0, h: 1 });
        } else {
            minimize(win);
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Resizing across shared edges
    // ---------------------------------------------------------------------------------------------

    /** The zones of a workspace's snapped windows, by window id. */
    function snappedZones(ws) {
        return new Map(
            ws.windows.filter(isSnapped).map((win) => [win.id, { ...stateOf(win).zone }]),
        );
    }

    /**
     * The windows along the edge of window `id` on `side` ("start" for its left or top edge) at
     * `line`, on `axis`: those with an edge on the line that overlap one already found across it,
     * each with the side of it on the line. An edge with windows on one side only is the window's
     * own.
     */
    function lineMembers(zones, id, side, axis, line) {
        const size = axis === "x" ? "w" : "h";
        const across = axis === "x" ? "y" : "x";
        const acrossSize = axis === "x" ? "h" : "w";
        const onLine = (z) =>
            near(z[axis], line) ? "start" : near(z[axis] + z[size], line) ? "end" : null;
        const overlap = (a, b) =>
            a[across] < b[across] + b[acrossSize] - EPSILON &&
            b[across] < a[across] + a[acrossSize] - EPSILON;
        const members = new Map([[id, side]]);
        for (let grew = true; grew; ) {
            grew = false;
            for (const [other, z] of zones) {
                const at = members.has(other) ? null : onLine(z);
                if (at !== null && [...members.keys()].some((m) => overlap(z, zones.get(m)))) {
                    members.set(other, at);
                    grew = true;
                }
            }
        }
        const shared = [...members.values()].some((at) => at !== side);
        return shared ? members : new Map([[id, side]]);
    }

    function resizeSnapped(win, edges, delta) {
        const ws = win.workspace;
        const span = snapSpan(ws);
        const start = resizing.zones;
        const zones = new Map([...start].map(([id, z]) => [id, { ...z }]));
        const own = start.get(win.id);
        for (const [axis, size, low, high, d] of [
            ["x", "w", "left", "right", delta.x / span.w],
            ["y", "h", "top", "bottom", delta.y / span.h],
        ]) {
            const min = MIN_SNAPPED / (axis === "x" ? span.w : span.h);
            for (const edge of [low, high]) {
                if (!edges[edge]) continue;
                const side = edge === low ? "start" : "end";
                const line = side === "start" ? own[axis] : own[axis] + own[size];
                const members = lineMembers(start, win.id, side, axis, line);
                // Every window along the line keeps at least the smallest size.
                let lo = 0;
                let hi = 1;
                for (const [id, at] of members) {
                    const z = start.get(id);
                    if (at === "start") hi = Math.min(hi, z[axis] + z[size] - min);
                    else lo = Math.max(lo, z[axis] + min);
                }
                const moved = clamp(line + d, lo, Math.max(lo, hi));
                for (const [id, at] of members) {
                    const from = start.get(id);
                    const z = zones.get(id);
                    if (at === "start") {
                        z[axis] = moved;
                        z[size] = from[axis] + from[size] - moved;
                    } else {
                        z[size] = moved - from[axis];
                    }
                }
            }
        }
        for (const [id, zone] of zones) {
            const other = bento.window(id);
            if (other === null) continue;
            stateOf(other).zone = zone;
            apply(other, { animate: false });
        }
    }

    function resizeFree(win, edges, delta) {
        const r = resizing.rect;
        const min = { w: Math.max(win.minSize.w, 48), h: Math.max(win.minSize.h, 48) };
        const max = { w: win.maxSize.w || Infinity, h: win.maxSize.h || Infinity };
        let { x, y, w, h } = r;
        if (edges.left || edges.right) {
            w = clamp(r.w + (edges.left ? -delta.x : delta.x), min.w, max.w);
            if (edges.left) x = r.x + r.w - w;
        }
        if (edges.top || edges.bottom) {
            h = clamp(r.h + (edges.top ? -delta.y : delta.y), min.h, max.h);
            if (edges.top) y = r.y + r.h - h;
        }
        const m = win.workspace.monitor;
        stateOf(win).free = { x: m.round(x), y: m.round(y), w: m.round(w), h: m.round(h) };
        apply(win, { animate: false });
    }

    // ---------------------------------------------------------------------------------------------
    // What's shown with the keyboard: the switcher, Snap Assist and the layouts picker
    // ---------------------------------------------------------------------------------------------
    //
    // One at a time, in `ui`: `{ kind, ws, count, selected, select(i), pick(i), teardown(picked) }`
    // and, for the switcher and Snap Assist, `windows`.

    /** Closes what's shown, and gives the keyboard back unless `release` is false. */
    function closeUi(picked = null, { release = true } = {}) {
        const current = ui;
        if (current === null) return;
        ui = null;
        current.teardown(picked);
        if (release && bento.keyboardGrabbed) bento.releaseKeyboard();
        bento.stateChanged();
    }

    /** Fades a node out, then takes it away. */
    function fadeAway(node) {
        node.set({ opacity: 0 });
        bento.setTimeout(() => node.remove(), MOTION.duration);
    }

    /** The scale and offset that fit `rect` in `box`, centred, never larger than it is. */
    function fit(rect, box) {
        const scale = Math.min(box.w / Math.max(1, rect.w), box.h / Math.max(1, rect.h), 1);
        return {
            scale,
            x: box.x + box.w / 2 - (rect.x + rect.w / 2),
            y: box.y + box.h / 2 - (rect.y + rect.h / 2),
        };
    }

    /** The whole view of a workspace, where a click outside what's shown closes it. */
    function viewRect(ws) {
        return { x: 0, y: 0, ...ws.monitor.size };
    }

    /**
     * Shows windows as thumbnails, each in a card with its title, over a panel, with a highlight
     * on the selected one. `cards` has `{ card, title, thumb }` rects for each window. Clicking a
     * card picks it, and pointing at one selects it; clicking elsewhere calls `cancel`.
     *
     * With `copies`, a thumbnail is a live copy of its window, and the windows stay where they
     * are. Without, it's the window itself, which leaves its place meanwhile and can then grow
     * from its thumbnail into where it goes.
     *
     * With `panelCloses`, a click on the panel away from the cards closes it too, for a panel that
     * fills the space it offers windows for. A click between the cards, or just beside one, is a
     * near miss, and does nothing.
     */
    function showThumbnails(
        ws,
        windows,
        cards,
        panel,
        selected,
        { kind, pick, copies = false, panelCloses = false },
    ) {
        const order = ws.windows.slice();
        const temporary = new Set();
        const root = bento.createNode("box", {
            opacity: 1,
            transitions: { opacity: MOTION },
            enter: { opacity: 0 },
        });
        layerOf(ws).append(root);
        const catcher = bento.createNode("box", { rect: viewRect(ws), interactive: true });
        catcher.addEventListener("click", () => closeUi());
        root.append(catcher);
        const backdrop = bento.createNode("box", {
            rect: panel,
            cornerRadius: RADIUS + 4,
            background: PANEL,
            border: { width: 1, color: PANEL_EDGE },
            interactive: true,
        });
        root.append(backdrop);
        if (panelCloses) {
            // The panel is above the catcher, so it takes the clicks that would close what's shown.
            backdrop.addEventListener("click", () => closeUi());
            root.append(
                bento.createNode("box", {
                    rect: grow(union(cards.map((c) => c.card)), CARD_GAP / 2),
                    interactive: true,
                }),
            );
        }
        const highlight = bento.createNode("box", {
            rect: grow(cards[selected].card, 3),
            cornerRadius: RADIUS,
            background: HIGHLIGHT,
            border: { width: 2, color: HIGHLIGHT_EDGE },
            transitions: { rect: MOTION },
        });
        root.append(highlight);

        const state = {
            kind,
            ws,
            windows,
            count: windows.length,
            selected,
            select(i) {
                state.selected = i;
                highlight.set({ rect: grow(cards[i].card, 3) });
                bento.stateChanged();
            },
            pick,
            teardown(picked) {
                if (copies) {
                    fadeAway(root);
                    return;
                }
                for (const win of windows) {
                    if (!ws.windows.includes(win)) continue;
                    win.node.set({ transform: IDENTITY, input: "app" });
                    if (temporary.has(win.id) && win !== picked) win.setVisible(false);
                }
                // Back where they were stacked.
                for (const win of order) {
                    if (ws.windows.includes(win)) ws.tree.append(win.node);
                }
                raiseLayer(ws);
                fadeAway(root);
            },
        };

        windows.forEach((win, i) => {
            const c = cards[i];
            const card = bento.createNode("box", {
                rect: c.card,
                cornerRadius: RADIUS - 2,
                interactive: true,
            });
            card.addEventListener("click", () => state.pick(i));
            // Only moving onto a card selects it: one that opens under a still pointer gets a
            // `pointerenter` too, and would take the selection from the keyboard.
            card.addEventListener("pointermove", () => {
                if (state.selected !== i) state.select(i);
            });
            root.append(card);
            card.append(
                bento.createNode("text", {
                    rect: c.title,
                    text: win.title ?? win.appId ?? "",
                    font: FONT,
                    color: TEXT,
                }),
            );
            if (copies) {
                // A copy shows a minimized window too, from what it last drew.
                card.append(
                    bento.createNode("copy", {
                        window: win,
                        rect: c.thumb,
                        cornerRadius: THUMB_RADIUS,
                    }),
                );
                return;
            }
            // A minimized window shows while it's a thumbnail.
            if (!win.visible) {
                temporary.add(win.id);
                win.setVisible(true);
            }
            win.node.set({ transitions: WINDOW_TRANSITIONS, input: "engine" });
            card.append(win.node);
            win.node.set({ transform: fit(win.rect ?? c.thumb, c.thumb) });
        });
        return state;
    }

    /** Cards for the switcher, in rows centred in the view, and the panel around them. */
    function switcherLayout(ws, windows) {
        const view = ws.monitor.workingArea;
        const m = ws.monitor;
        let height = clamp(Math.round(view.h * 0.2), 72, 200);
        for (let attempt = 0; ; attempt++) {
            const widths = windows.map((win) => {
                const r = win.rect ?? { w: 16, h: 10 };
                const w = (height * r.w) / Math.max(1, r.h);
                return Math.round(clamp(w, height * 0.6, height * 1.8));
            });
            const cardH = PAD + TITLE + PAD + height + PAD;
            const maxRow = view.w * 0.9 - 2 * OUTER;
            const rows = [[]];
            let rowW = 0;
            widths.forEach((w, i) => {
                const cardW = w + 2 * PAD;
                if (rows.at(-1).length > 0 && rowW + CARD_GAP + cardW > maxRow) {
                    rows.push([]);
                    rowW = 0;
                }
                rowW += (rows.at(-1).length > 0 ? CARD_GAP : 0) + cardW;
                rows.at(-1).push(i);
            });
            const rowWidth = (row) =>
                row.reduce((sum, i) => sum + widths[i] + 2 * PAD, 0) + (row.length - 1) * CARD_GAP;
            const innerH = rows.length * cardH + (rows.length - 1) * CARD_GAP;
            if (innerH + 2 * OUTER > view.h * 0.9 && attempt < 6) {
                height = Math.round(height * 0.75);
                continue;
            }
            const innerW = Math.max(...rows.map(rowWidth));
            const panel = {
                x: m.round(view.x + (view.w - innerW) / 2 - OUTER),
                y: m.round(view.y + (view.h - innerH) / 2 - OUTER),
                w: innerW + 2 * OUTER,
                h: innerH + 2 * OUTER,
            };
            const cards = [];
            rows.forEach((row, r) => {
                let x = panel.x + OUTER + (innerW - rowWidth(row)) / 2;
                const y = panel.y + OUTER + r * (cardH + CARD_GAP);
                for (const i of row) {
                    cards[i] = cardAt(m, x, y, widths[i], height);
                    x += widths[i] + 2 * PAD + CARD_GAP;
                }
            });
            return { cards, panel };
        }
    }

    /** A card at `x`, `y` with its title on top and a thumbnail `w` by `h` below. */
    function cardAt(m, x, y, w, h) {
        x = m.round(x);
        y = m.round(y);
        return {
            card: { x, y, w: w + 2 * PAD, h: PAD + TITLE + PAD + h + PAD },
            title: { x: x + PAD, y: y + PAD, w, h: TITLE },
            thumb: { x: x + PAD, y: y + PAD + TITLE + PAD, w, h },
        };
    }

    /** Cards for Snap Assist, in a grid that fills `rect` as well as it can. */
    function assistLayout(ws, windows, rect) {
        const m = ws.monitor;
        const n = windows.length;
        const inner = grow(rect, -OUTER);
        let best = null;
        for (let cols = 1; cols <= n; cols++) {
            const rows = Math.ceil(n / cols);
            const cellW = Math.min(420, (inner.w - (cols - 1) * CARD_GAP) / cols);
            const cellH = Math.min(320, (inner.h - (rows - 1) * CARD_GAP) / rows);
            const thumbW = cellW - 2 * PAD;
            const thumbH = cellH - TITLE - 3 * PAD;
            // Thumbnails are about as wide as windows: the more of that shape fits, the better.
            const score = Math.min(thumbW / 16, thumbH / 10);
            if (best === null || score > best.score) {
                best = { cols, rows, thumbW, thumbH, cellW, cellH, score };
            }
        }
        const { cols, rows, thumbW, thumbH, cellW, cellH } = best;
        const gridW = cols * cellW + (cols - 1) * CARD_GAP;
        const gridH = rows * cellH + (rows - 1) * CARD_GAP;
        const x0 = inner.x + (inner.w - gridW) / 2;
        const y0 = inner.y + (inner.h - gridH) / 2;
        const size = (v) => Math.max(1, Math.floor(v));
        const cards = windows.map((_, i) => {
            const col = i % cols;
            const row = Math.floor(i / cols);
            const x = x0 + col * (cellW + CARD_GAP);
            const y = y0 + row * (cellH + CARD_GAP);
            return cardAt(m, x, y, size(thumbW), size(thumbH));
        });
        return { cards, panel: rect };
    }

    /** Opens the window switcher on the focused monitor's workspace. */
    function openSwitcher(step) {
        const ws = bento.focusedMonitor?.activeWorkspace;
        if (ws === null || ws === undefined) return;
        if (ui !== null && ui.kind === "switcher" && ui.ws === ws) {
            ui.select((ui.selected + step + ui.count) % ui.count);
            return;
        }
        closeUi();
        const windows = byRecent(ws);
        if (windows.length === 0) return;
        // The keys held to open it: letting go of them picks. Shift goes back, so it doesn't count.
        const mods = bento.modifiers;
        const held = ["alt", "super", "ctrl"].filter((name) => mods[name]);
        const { cards, panel } = switcherLayout(ws, windows);
        const first = step > 0 ? Math.min(1, windows.length - 1) : windows.length - 1;
        ui = showThumbnails(ws, windows, cards, panel, first, {
            kind: "switcher",
            // The windows stay in their places behind the switcher.
            copies: true,
            pick: (i) => {
                const win = windows[i];
                closeUi(win);
                if (ws.windows.includes(win)) activate(win);
            },
        });
        ui.held = held;
        bento.grabKeyboard();
        bento.stateChanged();
    }

    /** Windows that Snap Assist can offer next to `win`: the others that aren't snapped. */
    function assistCandidates(win) {
        return byRecent(win.workspace).filter(
            (other) =>
                other !== win &&
                !isSnapped(other) &&
                other.mode !== "fullscreen" &&
                // A tab behind another is where its group is already.
                !(inGroup(other) && other.group.active !== other),
        );
    }

    /**
     * Offers the other windows to fill the space next to a window that just snapped: the first of
     * `zones`, or the largest free part of the working area. The rest of `zones` are offered after.
     * Returns whether it shows.
     */
    function offerAssist(win, zones = null) {
        const ws = win.workspace;
        if (!ws.settings["snap-assist"]) return false;
        const candidates = assistCandidates(win);
        const zone = zones?.[0] ?? freeZone(ws);
        if (candidates.length === 0 || zone === null) return false;
        closeUi(null, { release: false });
        const rect = zoneRect(ws, zone);
        const { cards, panel } = assistLayout(ws, candidates, rect);
        const rest = zones?.slice(1) ?? [];
        ui = showThumbnails(ws, candidates, cards, panel, 0, {
            kind: "assist",
            // The panel is the space left, and a click there leaves it empty.
            panelCloses: true,
            pick: (i) => {
                const picked = candidates[i];
                closeUi(picked, { release: false });
                if (!ws.windows.includes(picked)) return;
                snapTo(picked, zone);
                picked.focus();
                raise(picked);
                if (!offerAssist(picked, rest.length > 0 ? rest : null) && bento.keyboardGrabbed) {
                    bento.releaseKeyboard();
                }
            },
        });
        ui.zone = zone;
        // After a drop the keyboard can't be taken, and Snap Assist works with the pointer only.
        bento.grabKeyboard();
        bento.stateChanged();
        return true;
    }

    /** Shows the layouts picker near the top of the view, for `win`. */
    function openLayouts(win) {
        const ws = win.workspace;
        closeUi();
        const view = ws.monitor.workingArea;
        const m = ws.monitor;
        const frameW = 112;
        const frameH = Math.round((frameW * view.h) / Math.max(1, view.w));
        const panelW = LAYOUTS.length * frameW + (LAYOUTS.length - 1) * CARD_GAP + 2 * PAD;
        const panel = {
            x: m.round(view.x + (view.w - panelW) / 2),
            y: view.y + OUTER,
            w: panelW,
            h: frameH + 2 * PAD,
        };
        const root = bento.createNode("box", {
            opacity: 1,
            transitions: { opacity: MOTION },
            enter: { opacity: 0 },
        });
        layerOf(ws).append(root);
        const catcher = bento.createNode("box", { rect: viewRect(ws), interactive: true });
        catcher.addEventListener("click", () => closeUi());
        root.append(catcher);
        root.append(
            bento.createNode("box", {
                rect: panel,
                cornerRadius: RADIUS,
                background: PANEL,
                border: { width: 1, color: PANEL_EDGE },
                interactive: true,
            }),
        );

        const zones = [];
        const nodes = [];
        LAYOUTS.forEach((layout, l) => {
            const frame = {
                x: panel.x + PAD + l * (frameW + CARD_GAP),
                y: panel.y + PAD,
                w: frameW,
                h: frameH,
            };
            for (const zone of layout) {
                const i = zones.length;
                zones.push({ layout, zone });
                const rect = {
                    x: m.round(frame.x + zone.x * frame.w + 2),
                    y: m.round(frame.y + zone.y * frame.h + 2),
                    w: Math.max(1, m.round(zone.w * frame.w - 4)),
                    h: Math.max(1, m.round(zone.h * frame.h - 4)),
                };
                const node = bento.createNode("box", {
                    rect,
                    cornerRadius: 4,
                    background: i === 0 ? ZONE_PICKED : ZONE,
                    transitions: { background: MOTION },
                    interactive: true,
                });
                node.addEventListener("click", () => state.pick(i));
                // Only moving onto a zone selects it, as for the switcher's cards.
                node.addEventListener("pointermove", () => {
                    if (state.selected !== i) state.select(i);
                });
                root.append(node);
                nodes.push(node);
            }
        });

        const state = {
            kind: "layouts",
            ws,
            window: win,
            count: zones.length,
            selected: 0,
            select(i) {
                nodes[state.selected].set({ background: ZONE });
                state.selected = i;
                nodes[i].set({ background: ZONE_PICKED });
                bento.stateChanged();
            },
            pick(i) {
                const { layout, zone } = zones[i];
                closeUi(null, { release: false });
                if (!ws.windows.includes(win)) return;
                snapTo(win, zone);
                win.focus();
                raise(win);
                const rest = layout.filter((other) => other !== zone);
                if (!offerAssist(win, rest) && bento.keyboardGrabbed) bento.releaseKeyboard();
            },
            teardown() {
                fadeAway(root);
            },
        };
        ui = state;
        bento.grabKeyboard();
        bento.stateChanged();
    }

    bento.addEventListener("keydown", (e) => {
        if (ui === null) return;
        const steps = { Right: 1, Down: 1, Left: -1, Up: -1, ISO_Left_Tab: -1 };
        // The switcher's own keys go on through it, whatever they're bound to.
        const switching = { "switch-windows": 1, "switch-windows-back": -1 };
        const step =
            ui.kind === "switcher" && e.action?.name in switching
                ? switching[e.action.name]
                : e.key === "Tab"
                  ? e.modifiers.shift
                      ? -1
                      : 1
                  : steps[e.key];
        if (step !== undefined) {
            ui.select((ui.selected + step + ui.count) % ui.count);
        } else if (e.key === "Return" || e.key === "KP_Enter" || e.key === "space") {
            ui.pick(ui.selected);
        } else if (e.key === "Escape") {
            e.preventDefault();
            closeUi();
        }
    });

    bento.addEventListener("keyboardrelease", (e) => {
        // The engine's own releases are already done with.
        if (e.reason !== "engine") closeUi(null, { release: false });
    });

    bento.addEventListener("modifierschange", (e) => {
        if (ui?.kind === "switcher" && ui.held.length > 0) {
            if (!ui.held.some((name) => e.modifiers[name])) ui.pick(ui.selected);
        }
    });

    // ---------------------------------------------------------------------------------------------
    // Groups, shown as tabs
    // ---------------------------------------------------------------------------------------------

    /** Whether a window is in a group with another. */
    function inGroup(win) {
        return win.group !== null && win.group.windows.length > 1;
    }

    /**
     * Where the tab strip goes above `win`, as its group's active window or as a window others
     * are dropped on: right above where it is, or where it would be in a group.
     */
    function stripRect(win) {
        const frame = frameRect(win);
        if (frame === null) return null;
        const content = contentUnderStrip(win, frame);
        return { x: content.x, y: content.y - STRIP, w: content.w, h: STRIP };
    }

    /**
     * The window a window dragged with the pointer at `p` would join as a tab: the one whose
     * strip, or the space above it where its strip would go, has the pointer. A window drawn
     * above another covers what it covers of the other's.
     */
    function groupTarget(ws, p, dragged) {
        const within = (r, q) => r !== null && q.x >= r.x && q.x < r.x + r.w && q.y >= r.y && q.y < r.y + r.h;
        for (const win of ws.windows.slice().reverse()) {
            if (win.id === dragged?.id || !win.visible || win.mode === "fullscreen") continue;
            const strip = stripRect(win);
            if (within(strip, p)) return win;
            if (within(win.rect, p)) return null;
        }
        return null;
    }

    /**
     * Shows a group as tabs: its active window in the group's frame under the tab strip, with
     * the others hidden there, all of them sharing its place.
     */
    function present(group) {
        const active = group.active;
        const ws = active.workspace;
        members.set(group.id, group.windows.map((win) => win.id));
        const as = stateOf(active);
        for (const win of group.windows) {
            if (win === active) continue;
            if (win.workspace !== ws) win.moveTo(ws);
            const s = stateOf(win);
            s.free = as.free === null ? null : { ...as.free };
            s.zone = as.zone === null ? null : { ...as.zone };
            s.minimized = false;
            const mode = active.mode === "fullscreen" ? "normal" : active.mode;
            if (win.mode !== mode) win.setMode(mode);
            win.setVisible(false);
            apply(win);
            win.setData({ free: s.free, zone: s.zone, minimized: false });
        }
        active.setVisible(!as.minimized);
        apply(active);
        drawStrip(group);
        bento.stateChanged();
    }

    function removeStrip(id) {
        if (hover?.group === id) endHover();
        strips.get(id)?.remove();
        strips.delete(id);
    }

    /**
     * The tab under the pointer: its group and window, the timer that shows its window's
     * preview, and the preview once it shows.
     */
    let hover = null;

    /** The pointer came onto `win`'s tab at `tab`: its preview shows once the pointer rests. */
    function startHover(group, win, tab) {
        endHover();
        const timer = bento.setTimeout(() => showTabPreview(win, tab), PREVIEW_DELAY);
        hover = { group: group.id, win: win.id, timer, card: null };
    }

    /** The pointer left the tab, pressed it, or the tab is gone: no preview. */
    function endHover() {
        if (hover === null) return;
        bento.clearTimeout(hover.timer);
        hover.card?.remove();
        hover = null;
    }

    /**
     * A preview of `win` under its tab at `tab`, of an inactive tab: its window, live and scaled
     * down, on a card like the strip's.
     */
    function showTabPreview(win, tab) {
        const group = win.group;
        const strip = group === null ? undefined : strips.get(group.id);
        if (hover === null || strip === undefined || strip.parent === null || group.active === win) {
            return;
        }
        const { w, h } = win.size;
        const scale = Math.min(TAB_PREVIEW.w / Math.max(w, 1), TAB_PREVIEW.h / Math.max(h, 1), 1);
        const inner = { w: Math.round(w * scale), h: Math.round(h * scale) };
        const area = group.active.workspace.monitor.workingArea;
        const card = {
            x: clamp(tab.x, area.x, area.x + area.w - inner.w - 2 * PAD),
            y: strip.props.rect.y + strip.props.rect.h + TAB_GAP,
            w: inner.w + 2 * PAD,
            h: inner.h + 2 * PAD,
        };
        const node = bento.createNode("box", {
            rect: card,
            cornerRadius: RADIUS,
            background: PANEL,
            border: { width: 1, color: PANEL_EDGE },
            opacity: 0,
            transitions: { opacity: MOTION },
        });
        node.append(
            bento.createNode("copy", {
                rect: { x: card.x + PAD, y: card.y + PAD, w: inner.w, h: inner.h },
                window: win,
                cornerRadius: THUMB_RADIUS,
            }),
        );
        strip.parent.append(node);
        node.set({ opacity: 1 });
        hover.card = node;
    }

    /**
     * The tab strip above a group's active window: a tab for each window, the active one lit,
     * and the group's buttons, where the title bar button layout puts window buttons. Dragging
     * the strip moves the whole group, as dragging a window does, snapping and all.
     */
    function drawStrip(group) {
        const active = group.active;
        const rect = stripRect(active);
        if (rect === null || !active.visible || active.mode === "fullscreen") {
            removeStrip(group.id);
            return;
        }
        let strip = strips.get(group.id);
        if (strip === undefined) {
            strip = bento.createNode("box", {
                interactive: true,
                transitions: { transform: MOTION },
            });
            strip.addEventListener("pointerdown", (e) => pressStrip(group, strip, e));
            strips.set(group.id, strip);
        }
        for (const child of strip.children.slice()) child.remove();
        strip.set({
            rect,
            cornerRadius: RADIUS,
            background: PANEL,
            border: { width: 1, color: PANEL_EDGE },
            transform: dragTransform(active, true),
        });

        // The group's buttons, on the side the layout puts them, in its order.
        const { left, right } = buttonLayout(active.workspace);
        const size = STRIP - 2 * TAB_INSET;
        const place = (names, fromRight) =>
            names.forEach((name, i) => {
                const x = fromRight
                    ? rect.x + rect.w - TAB_INSET - (names.length - i) * size
                    : rect.x + TAB_INSET + i * size;
                strip.append(button(group, name, { x, y: rect.y + TAB_INSET, w: size, h: size }));
            });
        place(left, false);
        place(right, true);

        const windows = group.windows;
        const start = rect.x + TAB_INSET + left.length * size + (left.length > 0 ? TAB_GAP : 0);
        const end = rect.x + rect.w - TAB_INSET - right.length * size - (right.length > 0 ? TAB_GAP : 0);
        const room = end - start - (windows.length - 1) * TAB_GAP;
        const w = Math.max(1, Math.min(TAB_MAX, Math.floor(room / windows.length)));
        const h = size;
        // Its tabs are drawn anew, so a preview of one of them goes.
        if (hover?.group === group.id) endHover();
        windows.forEach((win, i) => {
            const tab = { x: start + i * (w + TAB_GAP), y: rect.y + TAB_INSET, w, h };
            const lit = win === active ? HIGHLIGHT : null;
            const node = bento.createNode("box", {
                rect: tab,
                cornerRadius: RADIUS - 4,
                background: lit,
                interactive: true,
                clip: true,
                transitions: { background: MOTION },
            });
            node.addEventListener("pointerdown", (e) => {
                e.stopPropagation();
                endHover();
                pressTab(win, e);
            });
            node.addEventListener("pointerenter", () => {
                if (win !== group.active) node.set({ background: TAB_HOVER });
                startHover(group, win, tab);
            });
            node.addEventListener("pointerleave", () => {
                node.set({ background: lit });
                if (hover?.win === win.id) endHover();
            });
            node.append(
                bento.createNode("image", {
                    rect: { x: tab.x + 8, y: tab.y + (h - ICON) / 2, w: ICON, h: ICON },
                    image: win.appId ?? "application-x-executable",
                }),
            );
            node.append(
                bento.createNode("text", {
                    rect: {
                        x: tab.x + 16 + ICON,
                        y: tab.y + (h - TAB_TEXT) / 2,
                        w: Math.max(0, w - 28 - ICON - TAB_CLOSE),
                        h: TAB_TEXT,
                    },
                    text: win.title ?? win.appId ?? "",
                    font: FONT,
                    color: win === active ? TEXT : TAB_DIM,
                }),
            );
            node.append(
                closeTab(win, {
                    x: tab.x + w - 4 - TAB_CLOSE,
                    y: tab.y + (h - TAB_CLOSE) / 2,
                    w: TAB_CLOSE,
                    h: TAB_CLOSE,
                }),
            );
            strip.append(node);
        });
        placeStrip(active, strip);
    }

    /**
     * The window buttons of the title bar button layout, on each side, of those a group has:
     * minimize, maximize, and close, which ungroups. Right side, in that order, when bento
     * doesn't say.
     */
    function buttonLayout(ws) {
        const given = ws.config.titleButtons ?? null;
        const known = (names) => (names ?? []).filter((name) => BUTTONS[name] !== undefined);
        if (given === null) return { left: [], right: ["minimize", "maximize", "close"] };
        return { left: known(given.left), right: known(given.right) };
    }

    /** A tab's close button at `rect`, which asks `win`'s app to close it. */
    function closeTab(win, rect) {
        const node = bento.createNode("box", {
            rect,
            cornerRadius: RADIUS - 6,
            interactive: true,
            transitions: { background: MOTION },
        });
        // The press is the button's, not the tab's, so it doesn't pick or drag the tab.
        node.addEventListener("pointerdown", (e) => e.stopPropagation());
        node.addEventListener("pointerenter", () => node.set({ background: HIGHLIGHT }));
        node.addEventListener("pointerleave", () => node.set({ background: null }));
        node.addEventListener("click", (e) => {
            e.stopPropagation();
            endHover();
            win.close();
        });
        node.append(
            bento.createNode("text", {
                rect: {
                    x: rect.x + (rect.w - GLYPH) / 2,
                    y: rect.y + (rect.h - TAB_TEXT) / 2,
                    w: GLYPH + 4,
                    h: TAB_TEXT,
                },
                text: BUTTONS.close,
                font: FONT,
                color: TAB_DIM,
            }),
        );
        return node;
    }

    /** One of a group's buttons, `name` from `BUTTONS`, at `rect`. */
    function button(group, name, rect) {
        const node = bento.createNode("box", {
            rect,
            cornerRadius: RADIUS - 4,
            interactive: true,
        });
        node.addEventListener("pointerdown", (e) => e.stopPropagation());
        node.addEventListener("pointerenter", () => node.set({ background: HIGHLIGHT }));
        node.addEventListener("pointerleave", () => node.set({ background: null }));
        node.addEventListener("click", (e) => {
            e.stopPropagation();
            const active = group.active;
            if (name === "minimize") minimize(active);
            else if (name === "maximize") {
                if (active.mode === "maximized") restore(active);
                else maximize(active);
            } else if (name === "close") ungroupAll(group);
        });
        const maximized = group.active.mode === "maximized";
        node.append(
            bento.createNode("text", {
                // Text is drawn from its left, so the glyph sits by its width in the middle.
                rect: {
                    x: rect.x + (rect.w - GLYPH) / 2,
                    y: rect.y + (rect.h - TAB_TEXT) / 2,
                    w: GLYPH + 4,
                    h: TAB_TEXT,
                },
                text: name === "maximize" && maximized ? BUTTONS.restore : BUTTONS[name],
                font: FONT,
                color: TEXT,
            }),
        );
        return node;
    }

    /** A press on the strip itself, not a tab or button: the whole group moves with the pointer. */
    function pressStrip(group, strip, e) {
        if (e.button !== 1 || e.target !== strip) return;
        const active = group.active;
        active.focus();
        raise(active);
        pulled = null;
        active.beginMove();
    }

    /**
     * Ungroups a group's windows, each on its own: the active one stays where it is, and the
     * others step down and to the right from it, so that each can be seen.
     */
    function ungroupAll(group) {
        const active = group.active;
        const ws = active.workspace;
        const from = targetRect(active);
        let step = 0;
        for (const win of group.windows) {
            if (win === active) continue;
            step += 1;
            const s = stateOf(win);
            s.zone = null;
            if (win.mode !== "normal") win.setMode("normal");
            const size = s.free ?? from;
            s.free = reachable(ws, {
                x: from.x + step * CASCADE_STEP,
                y: from.y + step * CASCADE_STEP,
                w: size.w,
                h: size.h,
            });
            win.setData({ free: s.free, zone: s.zone, minimized: false });
        }
        group.dissolve();
        ungrouped(group.id);
        active.focus();
        raise(active);
    }

    /**
     * Keeps a group's tab strip right above its active window: moved there with what's on it when
     * only its place changed, or drawn again.
     */
    function followStrip(group) {
        const strip = strips.get(group.id);
        const rect = stripRect(group.active);
        const from = strip?.props.rect;
        if (from === undefined || rect === null || from.w !== rect.w || from.h !== rect.h) {
            drawStrip(group);
            return;
        }
        const dx = rect.x - from.x;
        const dy = rect.y - from.y;
        const shift = (node) => {
            const r = node.props.rect;
            if (r !== undefined) node.set({ rect: { ...r, x: r.x + dx, y: r.y + dy } });
            node.children.forEach(shift);
        };
        if (dx !== 0 || dy !== 0) shift(strip);
    }

    /** Stacks a group's tab strip right above its active window. */
    function placeStrip(active, strip) {
        const tree = active.workspace.tree;
        const children = tree.children;
        const next = children[children.indexOf(active.node) + 1];
        if (next === strip) return;
        if (next === undefined) tree.append(strip);
        else tree.append(strip, next);
    }

    /**
     * A press on a tab: its window becomes the group's active one, and dragging it from there
     * pulls it out of the group, as a move of its own.
     */
    function pressTab(win, e) {
        if (e.button !== 1) return;
        const group = win.group;
        if (group === null) return;
        if (group.active !== win) {
            group.activate(win);
            present(group);
        }
        win.focus();
        raise(win);
        pulled = win.id;
        win.beginMove();
    }

    /**
     * `win`, dropped on `target`'s top band or tab strip, and `others`, the rest of its group,
     * join the target's group, or make one with it, as its active tab, in its place.
     */
    function join(win, target, others) {
        const ws = target.workspace;
        for (const other of others) {
            if (other.workspace !== ws) other.moveTo(ws);
        }
        const ts = stateOf(target);
        const s = stateOf(win);
        s.free = ts.free === null ? null : { ...ts.free };
        s.zone = ts.zone === null ? null : { ...ts.zone };
        s.minimized = false;
        if (win.mode !== target.mode) win.setMode(target.mode);
        let group = inGroup(target) ? target.group : null;
        if (group !== null) {
            for (const other of [win, ...others]) group.add(other);
            group.activate(win);
        } else {
            group = bento.createGroup([target, win, ...others], win);
        }
        if (group !== null) present(group);
        win.focus();
        raise(win);
        save(win);
    }

    /** A group is gone: its windows that are still here show again, each on its own. */
    function ungrouped(id) {
        removeStrip(id);
        const ids = members.get(id) ?? [];
        members.delete(id);
        for (const wid of ids) {
            const win = bento.window(wid);
            if (win === null || win.group !== null) continue;
            win.setVisible(!stateOf(win).minimized);
            apply(win);
        }
        bento.stateChanged();
    }

    bento.addEventListener("groupadd", (e) => {
        const group = e.group;
        group.addEventListener("change", () => present(group));
        group.addEventListener("remove", () => ungrouped(group.id));
        present(group);
    });

    // ---------------------------------------------------------------------------------------------
    // Windows
    // ---------------------------------------------------------------------------------------------

    /** Closes what's shown on a workspace, when windows come and go there. */
    function closeUiOn(ws) {
        if (ui !== null && ui.ws === ws) closeUi();
    }

    function onRemove(e) {
        const win = e.target;
        const ws = win.workspace;
        closeUiOn(ws);
        if (resizing?.id === win.id) resizing = null;
        if (drag?.id === win.id) {
            drag = null;
            hidePreview(ws);
        }
        forget(win);
        if (ws.focused === null || ws.focused === win) focusNext(ws, win);
        bento.stateChanged();
    }

    /** bento moved a window to another workspace, with one of its own actions. */
    function onMove(e) {
        const win = e.target;
        closeUiOn(e.from);
        closeUiOn(e.to);
        track(e.to);
        const s = stateOf(win);
        if (s.free !== null) s.free = mapRect(s.free, e.from, e.to);
        apply(win);
        save(win);
        if (e.activate) {
            win.focus();
            raise(win);
        } else {
            raiseLayer(e.to);
        }
        if (e.from.focused === null) focusNext(e.from);
    }

    /** Maximized fills the working area and fullscreen the monitor; leaving goes back. */
    /**
     * An app, an action or bento asks for fullscreen or maximized, or to leave it. A request is
     * about one of the two, and leaves the other as it is: a fullscreen window stays fullscreen
     * when it's maximized, and leaving fullscreen goes back to maximized if it was. Leaving a mode
     * the window isn't in changes nothing, like GTK's request to leave fullscreen as it starts a
     * move by the title bar, which would otherwise restore a maximized window under the pointer.
     */
    function onModeRequest(e) {
        e.preventDefault();
        const win = e.target;
        const s = stateOf(win);
        let fullscreen = win.mode === "fullscreen";
        let maximized = win.mode === "maximized" || (fullscreen && s.maximized);
        const request = e.request ?? {};
        if (request.fullscreen !== undefined) {
            fullscreen = request.fullscreen;
        } else if (request.maximized !== undefined) {
            maximized = request.maximized;
        } else {
            fullscreen = e.mode === "fullscreen";
            maximized = e.mode === "maximized" || (fullscreen && maximized);
        }
        s.maximized = fullscreen && maximized;
        const mode = fullscreen ? "fullscreen" : maximized ? "maximized" : "normal";
        if (mode === win.mode) {
            save(win);
            return;
        }
        win.setMode(mode);
        apply(win);
        save(win);
        if (win.workspace.focused === win) raise(win);
    }

    /** A click, an app or a taskbar asks for a window: it comes back if it's minimized. */
    function onActivateRequest(e) {
        const win = e.target;
        if (ui !== null && !ui.windows?.includes(win)) closeUi();
        activate(win);
    }

    function onMinimizeRequest(e) {
        minimize(e.target);
    }

    /** With floating off, dialogs come here: they're centred over their parent. */
    function onFloatRequest(e) {
        const win = e.target;
        if (e.reason !== "dialog" || e.parent === null || e.parent.workspace !== win.workspace) {
            // Every window is free already.
            return;
        }
        const s = stateOf(win);
        // The size it asked for is without the borders.
        const size =
            e.size === null
                ? win.size
                : { w: e.size.w + win.borders.w, h: e.size.h + win.borders.h };
        s.free = centredOver(e.parent, size);
        s.zone = null;
        if (win.mode !== "normal") win.setMode("normal");
        apply(win);
        save(win);
    }

    function onResizeBegin(e) {
        const win = e.target;
        if (win.mode !== "normal" || win.rect === null) {
            e.preventDefault();
            return;
        }
        closeUiOn(win.workspace);
        const snapped = stateOf(win).zone !== null;
        resizing = {
            id: win.id,
            rect: { ...win.rect },
            zones: snapped ? snappedZones(win.workspace) : null,
        };
    }

    function onResizeUpdate(e) {
        const win = e.target;
        if (resizing?.id !== win.id) return;
        if (resizing.zones !== null) resizeSnapped(win, e.edges, e.delta);
        else resizeFree(win, e.edges, e.delta);
    }

    function onResizeEnd(e) {
        if (resizing?.id !== e.target.id) return;
        const ids = resizing.zones === null ? [e.target.id] : [...resizing.zones.keys()];
        resizing = null;
        for (const id of ids) {
            const win = bento.window(id);
            if (win !== null) save(win);
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Dragging
    // ---------------------------------------------------------------------------------------------
    //
    // The dragged window stays the engine's, with its group: the engine places it under the
    // pointer on every move, which is its free place meanwhile, and its group's strip follows it.

    /**
     * A drag began, where the window is. Dragged by a tab, it leaves its group first, its top
     * where the strip's was; snapped or maximized, it gets its own size back, with the pointer at
     * the same spot on it in proportion.
     */
    function onDragStart(e) {
        const win = e.target;
        const ws = win.workspace;
        closeUiOn(ws);
        const offset = { ...e.offset };
        // A tab is on the strip, above the window.
        if (pulled === win.id && offset.y < 0 && inGroup(win)) {
            win.group.remove(win);
            offset.y += STRIP;
        }
        pulled = null;
        const s = stateOf(win);
        const rect = win.rect ?? { ...e.pointer, ...fitSize(ws, win.size) };
        const restoring = !isFree(win);
        const size = restoring ? fitSize(ws, s.free ?? rect) : { w: rect.w, h: rect.h };
        // The offset is on the window as it's drawn: at the size it last took, until it answers
        // the one it was given. A window that left fullscreen as the drag began is free, but still
        // drawn fullscreen.
        const drawn = win.settled || win.size.w <= 0 || win.size.h <= 0 ? rect : win.size;
        if (drawn.w !== size.w || drawn.h !== size.h) {
            offset.x = rescale(offset.x, drawn.w, size.w);
            // Held by the strip above it, it's held at the same height on the strip.
            offset.y = rescale(offset.y, drawn.h, size.h);
        }
        if (restoring) {
            s.zone = null;
            s.maximized = false;
            if (win.mode !== "normal") win.setMode("normal");
        }
        drag = {
            id: win.id,
            offset,
            size,
            from: ws,
            free: s.free === null ? null : { ...s.free },
            pointer: { ...e.pointer },
            thumb: false,
        };
        carry(win, e.pointer);
        // The rest of its group, and its strip's buttons, take its mode.
        if (inGroup(win)) present(win.group);
        win.focus();
        lift(win);
    }

    /**
     * The pointer moved: the window follows it, onto the workspace under it. Away from every
     * workspace, it stays where it is, and dropping it there snaps it nowhere.
     */
    function onDragMove(e) {
        const win = e.target;
        if (drag?.id !== win.id) return;
        if (e.workspace === null) {
            drag.pointer = null;
            shrink(win, false);
            hidePreview(win.workspace);
            return;
        }
        const ws = e.workspace;
        const from = win.workspace;
        if (ws !== from) {
            hidePreview(from);
            closeUiOn(ws);
            track(ws);
            win.moveTo(ws);
        }
        drag.pointer = { ...e.pointer };
        carry(win, e.pointer);
        // The rest of its group comes along.
        if (ws !== from && inGroup(win)) present(win.group);
        dragOver(ws, win, e.pointer);
        lift(win);
    }

    /** Places the dragged window under the pointer at `p`, with its group's strip. */
    function carry(win, p) {
        const m = win.workspace.monitor;
        const { offset, size } = drag;
        stateOf(win).free = { x: m.round(p.x - offset.x), y: m.round(p.y - offset.y), ...size };
        apply(win, { animate: false });
        if (inGroup(win) && win.group.active === win) followStrip(win.group);
    }

    /**
     * The drag ended. Dropped, the window snaps to the zone the pointer is at, joins the window
     * there as a tab, or stays where it is; cancelled, it stays where it was carried.
     */
    function onDragEnd(e) {
        const win = e.target;
        if (drag?.id !== win.id) return;
        const d = drag;
        shrink(win, false);
        drag = null;
        const ws = win.workspace;
        hidePreview(ws);
        const p = e.dropped ? d.pointer : null;
        const target = p === null ? null : dropTarget(ws, p);
        const joining = p === null || target !== null ? null : groupTarget(ws, p, win);
        if (ws !== d.from) {
            ws.monitor.focus();
            if (tracked.has(d.from.id) && d.from.focused === null) focusNext(d.from);
        }
        if (joining !== null) {
            const others = inGroup(win) ? win.group.windows.filter((other) => other !== win) : [];
            join(win, joining, others);
            return;
        }
        const s = stateOf(win);
        // Snapping by the drop keeps the place it had before as its own.
        s.free = (target === null ? null : ownPlace(d, ws)) ?? reachable(ws, s.free);
        s.zone = target === null || target === MAXIMIZE ? null : { ...target };
        s.minimized = false;
        if (target === MAXIMIZE) win.setMode("maximized");
        apply(win);
        save(win);
        win.focus();
        raise(win);
        if (s.zone !== null) offerAssist(win);
    }

    /** The free place a window had when its drag started, on `ws`, or null without one. */
    function ownPlace(d, ws) {
        if (d.free === null) return null;
        if (ws === d.from) return d.free;
        return tracked.has(d.from.id) ? mapRect(d.free, d.from, ws) : null;
    }

    function listen(win) {
        win.addEventListener("remove", onRemove);
        win.addEventListener("move", onMove);
        win.addEventListener("moderequest", onModeRequest);
        win.addEventListener("activaterequest", onActivateRequest);
        win.addEventListener("minimizerequest", onMinimizeRequest);
        win.addEventListener("floatrequest", onFloatRequest);
        win.addEventListener("resizebegin", onResizeBegin);
        win.addEventListener("resizeupdate", onResizeUpdate);
        win.addEventListener("resizeend", onResizeEnd);
        win.addEventListener("dragstart", onDragStart);
        win.addEventListener("dragmove", onDragMove);
        win.addEventListener("dragend", onDragEnd);
    }

    bento.addEventListener("windowadd", (e) => {
        const win = e.window;
        const ws = win.workspace;
        track(ws);
        listen(win);
        closeUiOn(ws);
        if (!recent.includes(win.id)) recent.push(win.id);

        const s = stateOf(win);
        if (e.reason === "adopt" && s.free !== null) {
            // It was this engine's before.
        } else if (e.reason !== "open" && e.rect !== null) {
            const shift = cameraShift.get(ws.id) ?? { x: 0, y: 0 };
            const r = e.rect;
            s.free = reachable(ws, { ...fitSize(ws, r), x: r.x - shift.x, y: r.y - shift.y });
        } else {
            const asked = win.size.w > 0 && win.size.h > 0 ? win.size : defaultSize(ws);
            const parent = e.nextTo !== null && e.nextTo.workspace === ws ? e.nextTo : null;
            s.free = parent !== null ? centredOver(parent, asked) : cascade(ws, asked, win);
        }
        win.setVisible(!s.minimized);
        apply(win);
        save(win);
        if (e.activate && !s.minimized) {
            win.focus();
            raise(win);
        } else {
            raiseLayer(ws);
        }
    });

    // Windows open at the size they ask for: the window decides.
    bento.addEventListener("newwindowsize", (e) => e.respondWith({ w: 0, h: 0 }));

    bento.addEventListener("focuschange", () => {
        const win = bento.focused;
        // Focus going to another window ends a tab's press.
        if (pulled !== null && win !== null && win.id !== pulled) pulled = null;
        if (win === null) return;
        touch(win);
        raise(win);
    });

    bento.addEventListener("action", (e) => {
        const switching = e.name === "switch-windows" || e.name === "switch-windows-back";
        if (!(switching && ui?.kind === "switcher")) closeUi();
        const win = e.window;
        if (switching) {
            openSwitcher(e.name === "switch-windows" ? 1 : -1);
            return;
        }
        if (e.name === "show-desktop") {
            const ws = win?.workspace ?? bento.focusedMonitor?.activeWorkspace;
            if (ws) showDesktop(ws);
            return;
        }
        // The rest act on a window that shows.
        if (win === null || !win.visible || win.mode === "fullscreen") return;
        switch (e.name) {
            case "snap-left":
                return snapSide(win, "left");
            case "snap-right":
                return snapSide(win, "right");
            case "snap-up":
                return snapUp(win);
            case "snap-down":
                return snapDown(win);
            case "show-layouts":
                return openLayouts(win);
            case "minimize":
                return minimize(win);
            case "move-to-monitor-left":
                return moveToMonitor(win, "left");
            case "move-to-monitor-right":
                return moveToMonitor(win, "right");
        }
    });

    // Monitors and the config: snapped and maximized windows follow the working area and gaps.
    function placeAll() {
        for (const win of bento.windows) apply(win);
    }
    bento.addEventListener("configchange", placeAll);
    const watchMonitor = (monitor) => monitor.addEventListener("change", placeAll);
    bento.monitors.forEach(watchMonitor);
    bento.addEventListener("monitoradd", (e) => watchMonitor(e.monitor));
    bento.addEventListener("workspaceadd", (e) => track(e.workspace));
    for (const monitor of bento.monitors) monitor.workspaces.forEach(track);

    bento.addEventListener("unload", (e) => {
        e.saveState({ recent, desktops: [...desktops] });
    });

    // Readable from outside: where each window is snapped, which are minimized, the order Alt+Tab
    // goes in, and what's shown.
    bento.exposeState(() => ({
        windows: bento.windows.map((win) => {
            const s = stateOf(win);
            return { id: win.id, zone: s.zone, free: s.free, minimized: s.minimized };
        }),
        recent: recent.filter((id) => bento.window(id) !== null),
        groups: [...members].map(([id, ids]) => ({ id, windows: ids, tabs: strips.has(id) })),
        showing:
            ui === null
                ? null
                : {
                      kind: ui.kind,
                      workspace: ui.ws.id,
                      windows: ui.windows?.map((win) => win.id) ?? null,
                      selected: ui.selected,
                  },
    }));
}
