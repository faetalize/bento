// bento's layout engine: windows on a grid of cells.
//
// The workspace is a strip of cells, 12 rows tall by default (the `rows` setting), that scrolls
// horizontally without end. The view is a multiple of 12 columns wide, whichever makes the cells
// closest to square. Every tiled window covers a rectangle of whole cells: a starting column and
// row plus a span. Windows are independent of each other: they can sit in different rows, stack
// on top of each other and leave holes. Moving or resizing one pushes the others out of the way,
// in order, and with left gravity (the `gravity` setting, on by default) windows slide left within
// their rows until they touch another window or column 0, which is the fixed left edge of the
// strip.
//
// This file has two parts:
//
// 1. The cell grid: pure arithmetic on rectangles of cells, with no windows, pixels or camera.
//    `Grid`, `Area` and `CellMetrics` are exported so that tests can check them on
//    their own.
// 2. The engine: it runs once for the whole session and keeps a space for each workspace, with
//    one item on its grid per window, or per group of several windows sharing an area, and maps
//    the grid onto window rects, focus, the camera and actions. Actions that cross from one
//    workspace or monitor to another are handled between spaces. Groups are bento groups, drawn
//    as a carousel, and the carousels and hints are drawn with nodes.
//
// Coordinates: column 0 of the grid starts at x = 0 on the canvas, and the camera's x is where
// the left edge of the view is, so a window in column 0 shows at the left edge of the view when
// the camera is at x = -gap. The camera never moves vertically: tiles sit at their y in the view.
//
// The camera only moves when the focused window would otherwise leave the view, and for actions
// about the view itself: focusing another window, centering, fullscreen, swiping.
// Layout changes like closing windows, pushes and gravity never move it; the windows that move
// slide into place on screen while the rest stay still.

// Arguments shared by several actions.
const INDEX = [{ name: "index", type: "number", description: "Counting from 1." }];
const SIZE = [
    {
        name: "change",
        type: "size",
        description: 'A size like "50%" or "800", or a change like "+10%" or "-100".',
    },
];
// The window switcher's argument: which windows it lists, in the order S goes through them.
const SWITCH_SCOPES = ["all", "workspace", "monitor"];
const SWITCH_SCOPE_ARG = {
    name: "scope",
    type: "choice",
    choices: SWITCH_SCOPES,
    default: "all",
    description: "Which windows: every one, the focused workspace's, or the focused monitor's.",
};

export const meta = {
    api: 2,
    name: "bento",
    description: "Windows on a scrolling grid.",
    // Every action, with its default keys. A window's stack is the windows covering
    // the same column of cells, and places are where windows start, counting from the left.
    actions: {
        "focus-left": {
            description: "Focus the window to the left. In a group, its own windows come first.",
            bind: ["Mod+Left", "Mod+H", "Mod+WheelScrollLeft", "Mod+Shift+WheelScrollUp"],
            important: true,
        },
        "focus-right": {
            description: "Focus the window to the right. In a group, its own windows come first.",
            bind: ["Mod+Right", "Mod+L", "Mod+WheelScrollRight", "Mod+Shift+WheelScrollDown"],
            important: true,
        },
        "focus-first": { description: "Focus the leftmost window in the row.", bind: "Mod+Home" },
        "focus-last": { description: "Focus the rightmost window in the row.", bind: "Mod+End" },
        "focus-right-or-first": {
            description: "Focus the nearest window to the right, or the leftmost one in the row.",
        },
        "focus-left-or-last": {
            description: "Focus the nearest window to the left, or the rightmost one in the row.",
        },
        "focus-index": {
            description: "Focus the window at a place where windows start, from the left.",
            args: INDEX,
        },
        "focus-in-stack": {
            description: "Focus a window in the focused window's stack, from the top.",
            args: INDEX,
        },
        "focus-down": {
            description: "Focus the nearest window below, even diagonally.",
            bind: ["Mod+Down", "Mod+J"],
            important: true,
        },
        "focus-up": {
            description: "Focus the nearest window above, even diagonally.",
            bind: ["Mod+Up", "Mod+K"],
            important: true,
        },
        "focus-down-or-left": {
            description: "Focus the window right below, or the nearest window to the left.",
        },
        "focus-down-or-right": {
            description: "Focus the window right below, or the nearest window to the right.",
        },
        "focus-up-or-left": {
            description: "Focus the window right above, or the nearest window to the left.",
        },
        "focus-up-or-right": {
            description: "Focus the window right above, or the nearest window to the right.",
        },
        "focus-stack-top": { description: "Focus the top window in the focused window's stack." },
        "focus-stack-bottom": {
            description: "Focus the bottom window in the focused window's stack.",
        },
        "focus-down-or-top": {
            description: "Focus the window right below, or the top of the stack from the bottom.",
        },
        "focus-up-or-bottom": {
            description: "Focus the window right above, or the bottom of the stack from the top.",
        },
        "move-left": {
            description: "Move the focused window to the left. In a group it moves along the group, and otherwise by one cell, swapping with a window in the way.",
            bind: [
                "Mod+Ctrl+Left",
                "Mod+Ctrl+H",
                "Mod+Ctrl+WheelScrollLeft",
                "Mod+Ctrl+Shift+WheelScrollUp",
            ],
            important: true,
        },
        "move-right": {
            description: "Move the focused window to the right. In a group it moves along the group, and otherwise by one cell, swapping with a window in the way.",
            bind: [
                "Mod+Ctrl+Right",
                "Mod+Ctrl+L",
                "Mod+Ctrl+WheelScrollRight",
                "Mod+Ctrl+Shift+WheelScrollDown",
            ],
            important: true,
        },
        "move-first": {
            description: "Move the focused window to the start of its rows, pushing others right.",
            bind: "Mod+Ctrl+Home",
        },
        "move-last": {
            description: "Move the focused window past the end of the grid in its rows.",
            bind: "Mod+Ctrl+End",
        },
        "move-to-index": {
            description: "Move the focused window to a place where windows start, from the left.",
            args: INDEX,
        },
        "move-down": {
            description: "Move the focused window one cell down.",
            bind: ["Mod+Ctrl+Down", "Mod+Ctrl+J"],
            important: true,
        },
        "move-up": {
            description: "Move the focused window one cell up.",
            bind: ["Mod+Ctrl+Up", "Mod+Ctrl+K"],
            important: true,
        },
        "stack-from-right": {
            description: "Stack the window to the right under the focused one.",
            bind: "Mod+Comma",
        },
        "unstack": {
            description: "Take the focused window out of its stack or its group, to the right.",
            bind: "Mod+Period",
        },
        "group": {
            description:
                "Pick the focused window to group, or unpick it. Letting go of the keys held groups the picked windows where the first one is; one picked window leaves its group.",
            bind: "Mod+W",
        },
        "center": { description: "Center the focused window in the view.", bind: "Mod+C" },
        "center-visible": {
            description: "Center the windows that are fully in view, together.",
            bind: "Mod+Ctrl+C",
        },
        "cycle-width": {
            description: "Switch the focused window to the next preset width.",
            bind: "Mod+R",
        },
        "cycle-width-back": {
            description: "Switch the focused window to the previous preset width.",
            bind: "Mod+Shift+R",
        },
        "cycle-height": {
            description: "Switch the window to the next preset height.",
            bind: "Mod+Ctrl+Shift+R",
        },
        "cycle-height-back": {
            description: "Switch the window to the previous preset height.",
        },
        "toggle-full-width": {
            description: "Toggle the focused window between the full view width and its own width.",
            bind: "Mod+F",
        },
        "set-width": {
            description: "Set or change the focused window's width, in whole cells.",
            args: SIZE,
            bind: [{ key: "Mod+Minus", args: ["-10%"] }, { key: "Mod+Equal", args: ["+10%"] }],
        },
        "set-height": {
            description: "Set or change the window's height, in whole cells.",
            args: SIZE,
            bind: [
                { key: "Mod+Shift+Minus", args: ["-10%"] },
                { key: "Mod+Shift+Equal", args: ["+10%"] },
            ],
        },
        "full-height": { description: "Make the window as tall as the grid.", bind: "Mod+Ctrl+R" },
        "fill-width": {
            description: "Grow the focused window into the empty cells beside it in view.",
            bind: "Mod+Ctrl+F",
        },

        // Where the grid ends, these go on to the monitor or workspace beside it.
        "focus-left-or-monitor": {
            description: "Focus the nearest window to the left, or the monitor to the left when there is none.",
        },
        "focus-right-or-monitor": {
            description: "Focus the nearest window to the right, or the monitor to the right when there is none.",
        },
        "focus-up-or-workspace": {
            description: "Focus the nearest window above, or the workspace above when there is none.",
        },
        "focus-down-or-workspace": {
            description: "Focus the nearest window below, or the workspace below when there is none.",
        },
        // The grid has no end to the right, so only moving left, up and down can run out of room.
        "move-left-or-to-monitor": {
            description: "Move the focused window one cell left, or to the monitor to the left when it can't.",
        },
        "move-up-or-to-workspace": {
            description: "Move the focused window one cell up, or to the workspace above when it can't.",
            bind: ["Mod+Ctrl+Shift+Page_Up", "Mod+Ctrl+Shift+I"],
        },
        "move-down-or-to-workspace": {
            description: "Move the focused window one cell down, or to the workspace below when it can't.",
            bind: ["Mod+Ctrl+Shift+Page_Down", "Mod+Ctrl+Shift+U"],
        },
        "move-to-workspace": {
            description: "Move the focused window, with its group, to a workspace of the focused monitor.",
            args: [
                {
                    name: "workspace",
                    type: "workspace",
                    description: "An index counting from 1, or a name.",
                },
            ],
            bind: [
                { key: "Mod+Ctrl+Shift+1", args: [1] },
                { key: "Mod+Ctrl+Shift+2", args: [2] },
                { key: "Mod+Ctrl+Shift+3", args: [3] },
                { key: "Mod+Ctrl+Shift+4", args: [4] },
                { key: "Mod+Ctrl+Shift+5", args: [5] },
                { key: "Mod+Ctrl+Shift+6", args: [6] },
                { key: "Mod+Ctrl+Shift+7", args: [7] },
                { key: "Mod+Ctrl+Shift+8", args: [8] },
                { key: "Mod+Ctrl+Shift+9", args: [9] },
            ],
        },
        "move-to-monitor": {
            description: "Move the focused window, with its group, to the active workspace of a monitor.",
            args: [{ name: "monitor", type: "monitor", description: "A connector name, like DP-2." }],
        },

        // Each takes two presses: the first picks the focused window, then focus another window
        // and press again. Pressing again on the same window cancels.
        "split-h": {
            description: "Share a window's space with another, side by side.",
            bind: "Mod+S",
        },
        "split-v": {
            description: "Share a window's space with another, stacked.",
            bind: "Mod+Ctrl+S",
        },
        swap: { description: "Swap two windows.", bind: "Mod+X" },
        // Also two presses: the first highlights where the window would go, the direction keys
        // move the highlight between seams, and the second press puts it there.
        stuff: { description: "Squeeze the focused window between two others.", bind: "Mod+G" },
        "switch-windows": {
            description:
                "Switch windows, the most recently used first. Letting go of the keys held switches to the one selected.",
            args: [SWITCH_SCOPE_ARG],
            bind: ["Alt+Tab", "Mod+Tab"],
        },
        "switch-windows-back": {
            description: "Switch windows, from the least recently used.",
            args: [SWITCH_SCOPE_ARG],
            bind: ["Alt+Shift+Tab", "Mod+Shift+Tab"],
        },
        "switch-app-windows": {
            description: "Switch between the windows of the focused window's app, the most recently used first.",
            args: [SWITCH_SCOPE_ARG],
            bind: ["Alt+grave", "Mod+grave"],
        },
        "switch-app-windows-back": {
            description: "Switch between the windows of the focused window's app, from the least recently used.",
            args: [SWITCH_SCOPE_ARG],
            bind: ["Alt+Shift+grave", "Mod+Shift+grave"],
        },
    },
    settings: {
        gravity: {
            type: "boolean",
            page: "engine",
            default: true,
            description: "Windows fall to the left.",
        },
        rows: {
            type: "number",
            page: "engine",
            default: 12,
            description: "How many rows of cells the grid has, from 1 to 48, or as many as fit.",
        },
        "center-focused-window": {
            type: "choice",
            page: "engine",
            choices: ["never", "always", "on-overflow"],
            default: "never",
            description: "When to center a window that gets focus.",
        },
        "always-center-single-window": {
            type: "boolean",
            page: "engine",
            default: false,
            description: "Center a window when no two windows are side by side.",
        },
        "default-width": {
            type: "size",
            page: "engine",
            default: "50%",
            description: "The width new windows open with. Left empty, the window picks.",
        },
        "preset-widths": {
            type: "size",
            page: "engine",
            list: true,
            default: ["33.333%", "50%", "66.667%"],
            description: "The widths that cycling widths goes through.",
        },
        "preset-heights": {
            type: "size",
            page: "engine",
            list: true,
            default: ["33.333%", "50%", "66.667%"],
            description: "The heights that cycling heights goes through.",
        },
        "hint-color": {
            type: "color",
            page: "engine",
            default: "#7fc8ff80",
            description: "The color of the hints that show a picked window and where a dragged one would land.",
        },
        "focus-follows-mouse": {
            type: "choice",
            page: "engine",
            choices: ["never", "in-view", "always"],
            default: "never",
            description:
                "Focus a window when the pointer comes onto it: never, only a window already in view, or always.",
        },
        "switcher-open-delay": {
            type: "number",
            page: "multitasking",
            group: "Window Switcher",
            default: 150,
            description:
                "Milliseconds the window switcher's keys are held before it shows. A quicker press switches to the window used before.",
        },
        "switcher-preview-height": {
            type: "number",
            page: "multitasking",
            group: "Window Switcher",
            default: 240,
            description: "How tall the window switcher's previews are at most, in pixels. Many windows make them smaller.",
        },
        "switcher-save-preference": {
            type: "boolean",
            page: "multitasking",
            group: "Window Switcher",
            default: false,
            description:
                "The window switcher lists the windows it listed last, whatever its bind says. P in the switcher turns it on or off.",
        },
        "switcher-saved-scope": {
            type: "choice",
            page: "multitasking",
            group: "Window Switcher",
            choices: SWITCH_SCOPES,
            default: "all",
            description:
                "Which windows the window switcher lists while it saves its preference: every one, the focused workspace's, or the focused monitor's.",
        },
        "scroll-when-dragging": {
            type: "boolean",
            page: "multitasking",
            group: "Dragging",
            default: true,
            description: "Scroll the view while something dragged from an app, like a file, is held near its left or right edge.",
        },
    },
    windowRules: {
        "default-width": {
            type: "size",
            default: null,
            description: "The width the window opens with. Left empty, the window picks.",
        },
        "default-height": {
            type: "size",
            default: null,
            description: "The height the window opens with. Left out, as tall as the grid.",
        },
        "open-full-width": {
            type: "boolean",
            default: false,
            description: "Open the window as wide as the view.",
        },
    },
};

// =================================================================================================
// Part 1: the cell grid
// =================================================================================================
//
// Positions never depend on where the windows are: column 0 stays put, and nothing gets
// renumbered to start at the leftmost window.

/** Default number of rows in the grid. 12 divides evenly into halves, thirds, quarters, sixths. */
export const DEFAULT_ROWS = 12;
/** Most rows the `rows` setting can give the grid. */
export const MAX_ROWS = 48;
/** Rows past the default that would come out shorter than this don't fit on a monitor. */
export const MIN_ROW_HEIGHT = 16;

/** A row count from the `rows` setting or saved state: a whole number from 1 to `MAX_ROWS`. */
export function validRows(value) {
    return Number.isFinite(value) ? clamp(round(value), 1, MAX_ROWS) : DEFAULT_ROWS;
}

/** The number of columns across the view is a multiple of this, for the same reason. */
export const COLS_MULTIPLE = 12;

/** Largest width of a window in columns, which keeps cell arithmetic far from overflowing. */
export const MAX_COLS = 10000;

/** Direction for a grid operation. */
export const Direction = Object.freeze({ Left: "left", Right: "right", Up: "up", Down: "down" });
const { Left, Right, Up, Down } = Direction;

function opposite(dir) {
    return { [Left]: Right, [Right]: Left, [Up]: Down, [Down]: Up }[dir];
}

export function isHorizontal(dir) {
    return dir === Left || dir === Right;
}

/** Truncates to an integer, like Rust's `as i32`, without ever giving -0. */
function toInt(x) {
    return Math.trunc(x) + 0 || 0;
}

/** Rounds halves away from zero, like Rust's `f64::round`, to an integer. */
export function round(x) {
    return toInt(Math.sign(x) * Math.round(Math.abs(x)));
}

function clamp(value, min, max) {
    return Math.min(Math.max(value, min), max);
}

/** Compares two arrays of numbers element by element, like Rust tuples. */
function compareKeys(a, b) {
    for (let i = 0; i < a.length; i++) {
        if (a[i] !== b[i]) {
            return a[i] < b[i] ? -1 : 1;
        }
    }
    return 0;
}

/** Sorts `array` in place by `key`, which returns an array of numbers. The sort is stable. */
function sortBy(array, key) {
    return array.sort((a, b) => compareKeys(key(a), key(b)));
}

/** The element with the smallest key, the first one on ties, like Rust's `min_by_key`. */
function minBy(array, key) {
    let best = null;
    let bestKey = null;
    for (const value of array) {
        const k = key(value);
        if (bestKey === null || compareKeys(k, bestKey) < 0) {
            best = value;
            bestKey = k;
        }
    }
    return best;
}

/** The element with the largest key, the last one on ties, like Rust's `max_by_key`. */
function maxBy(array, key) {
    let best = null;
    let bestKey = null;
    for (const value of array) {
        const k = key(value);
        if (bestKey === null || compareKeys(k, bestKey) >= 0) {
            best = value;
            bestKey = k;
        }
    }
    return best;
}

/** Rectangle of whole cells. Areas never change; methods return new ones. */
export class Area {
    constructor(col, row, cols, rows) {
        /** Leftmost column. */
        this.col = col;
        /** Topmost row. */
        this.row = row;
        /** Width in columns. */
        this.cols = cols;
        /** Height in rows. */
        this.rows = rows;
        Object.freeze(this);
    }

    static from({ col, row, cols, rows }) {
        return new Area(col, row, cols, rows);
    }

    /** One past the rightmost column. */
    get right() {
        return this.col + this.cols;
    }

    /** One past the bottom row. */
    get bottom() {
        return this.row + this.rows;
    }

    /** This area with some of its fields changed. */
    with({ col = this.col, row = this.row, cols = this.cols, rows = this.rows }) {
        return new Area(col, row, cols, rows);
    }

    equals(other) {
        return (
            other !== null &&
            this.col === other.col &&
            this.row === other.row &&
            this.cols === other.cols &&
            this.rows === other.rows
        );
    }

    overlaps(other) {
        return (
            this.col < other.right &&
            other.col < this.right &&
            this.row < other.bottom &&
            other.row < this.bottom
        );
    }

    shifted(dx, dy) {
        return this.with({ col: this.col + dx, row: this.row + dy });
    }

    /** Span perpendicular to `dir`: rows for horizontal directions, columns for vertical ones. */
    crossSpan(dir) {
        return isHorizontal(dir) ? [this.row, this.bottom] : [this.col, this.right];
    }

    toJSON() {
        return { col: this.col, row: this.row, cols: this.cols, rows: this.rows };
    }
}

/**
 * Windows placed on the cell grid, by key. Keys can be anything; they're compared with `===`.
 *
 * Every change pushes overlapping windows out of the way, then collapses empty columns, or with
 * left gravity, slides windows left. Changes that would push a window past column 0 with gravity
 * don't happen at all.
 */
export class Grid {
    constructor(rows = DEFAULT_ROWS) {
        if (!(rows > 0)) {
            throw new Error("a grid needs at least one row");
        }
        /** Number of rows. */
        this.rows = rows;
        /** Whether windows slide left within their rows until they touch another window. */
        this.gravity = false;
        /** Window held in place by the pointer, which gravity doesn't move until it's released. */
        this.pinned = null;
        /** Windows and their areas, in insertion order, as `{ key, area }`. */
        this.items = [];
    }

    clone() {
        const grid = new Grid(this.rows);
        grid.gravity = this.gravity;
        grid.pinned = this.pinned;
        grid.items = this.snapshot();
        return grid;
    }

    equals(other) {
        return (
            this.rows === other.rows &&
            this.gravity === other.gravity &&
            this.pinned === other.pinned &&
            sameItems(this.items, other.items)
        );
    }

    /** Copy of the items, to restore if a change doesn't go through. */
    snapshot() {
        return this.items.map(({ key, area }) => ({ key, area }));
    }

    /**
     * Pins a window in place against gravity, like holding it with the pointer, or releases the
     * pin with `null` and lets the window fall.
     */
    setPinned(key) {
        this.pinned = key;
        this.normalize();
    }

    /** Turns left gravity on or off. Turning it on slides windows left right away. */
    setGravity(gravity) {
        this.gravity = gravity;
        this.normalize();
    }

    get length() {
        return this.items.length;
    }

    /** Width of the strip in columns: one past the rightmost column that a window covers. */
    width() {
        if (this.items.length === 0) {
            return 0;
        }
        return Math.max(...this.items.map(({ area }) => area.right));
    }

    area(key) {
        const item = this.items.find((item) => item.key === key);
        return item ? item.area : null;
    }

    keys() {
        return this.items.map(({ key }) => key);
    }

    idx(key) {
        return this.items.findIndex((item) => item.key === key);
    }

    /** Clamps an area to a valid size and to the rows of the grid. */
    clampArea(area) {
        const col = this.gravity ? Math.max(area.col, 0) : area.col;
        const cols = clamp(area.cols, 1, MAX_COLS);
        const rows = clamp(area.rows, 1, this.rows);
        const row = clamp(area.row, 0, this.rows - rows);
        return new Area(col, row, cols, rows);
    }

    /** Inserts a window at `area`, pushing overlapping windows to the right. */
    insert(key, area) {
        this.items.push({ key, area: this.clampArea(area) });
        this.settle([this.items.length - 1], Right);
        this.normalize();
    }

    /**
     * Inserts a window of `cols` × `rows` cells right of `after`, or at the end of the strip.
     *
     * The window lines up with the top of `after` where it fits.
     */
    insertAfter(key, after, cols, rows) {
        const a = after === null || after === undefined ? null : this.area(after);
        this.insert(
            key,
            a ? new Area(a.right, a.row, cols, rows) : new Area(this.width(), 0, cols, rows),
        );
    }

    /**
     * Resizes every window to its span from `span(key)`, which returns `[cols, rows]`, and scales
     * column positions by `ratio`, for a grid with different cells. With a different number of
     * `rows`, windows also move to new rows, see `rowsFor`.
     *
     * Windows keep their order; ones that would overlap the windows before them move right.
     */
    rescale(ratio, span, rows = this.rows) {
        const oldRows = this.rows;
        this.rows = rows;
        const vertical = rows === oldRows ? null : this.rowsFor(oldRows, span);
        this.items.forEach((item, i) => {
            const [cols, spanRows] = span(item.key);
            const col = round(item.area.col * ratio);
            const [row, height] = vertical?.get(i) ?? [item.area.row, spanRows];
            item.area = this.clampArea(new Area(col, row, cols, height));
        });

        // Going left to right, every window before the current one is already in its final place.
        const order = sortBy([...this.items.keys()], (i) => [
            this.items[i].area.col,
            this.items[i].area.row,
        ]);
        order.forEach((i, n) => {
            const area = this.items[i].area;
            let col = area.col;
            for (const j of order.slice(0, n)) {
                const b = this.items[j].area;
                if (b.row < area.bottom && area.row < b.bottom) {
                    col = Math.max(col, b.right);
                }
            }
            this.items[i].area = area.with({ col });
        });

        this.normalize();
    }

    /**
     * Where each window goes, `[row, rows]` by index, on the grid's rows from `oldRows`. A window
     * takes its span from `span(key)` and its top from its row scaled, except that windows that
     * met still meet, ones that reached the bottom still do, and every window leaves a row for each
     * window stacked under it. So a stack still fills the height, as long as the grid has a row
     * for each of its windows; the ones that don't fit move right.
     */
    rowsFor(oldRows, span) {
        const ratio = this.rows / oldRows;
        const keys = [...this.items.keys()];
        const area = (i) => this.items[i].area;
        const sharesCols = (a, b) => a.col < b.right && b.col < a.right;

        // How many windows are stacked under each, bottom up.
        const under = new Map();
        for (const i of sortBy(keys, (i) => [-area(i).row])) {
            const below = keys.filter(
                (j) => sharesCols(area(i), area(j)) && area(j).row >= area(i).bottom,
            );
            under.set(i, Math.max(0, ...below.map((j) => under.get(j) + 1)));
        }

        /** `[top, bottom]` of the windows placed so far, top down. */
        const placed = new Map();
        const bottomOf = (j) => placed.get(j)[1];
        for (const i of sortBy(keys, (i) => [area(i).row, area(i).col])) {
            const a = area(i);
            const above = [...placed.keys()].filter(
                (j) => sharesCols(a, area(j)) && area(j).bottom <= a.row,
            );
            const meeting = above.filter((j) => area(j).bottom === a.row);
            const room = this.rows - under.get(i);

            // Never above the windows placed above it. Past the last row, the window ends up on
            // one of them, and moves right.
            const floor = Math.max(0, ...above.map(bottomOf));
            let top =
                meeting.length > 0
                    ? Math.max(...meeting.map(bottomOf))
                    : Math.max(round(a.row * ratio), floor);
            top = Math.max(Math.min(top, room - 1), floor);
            const bottom = a.bottom === oldRows ? room : top + span(this.items[i].key)[1];
            placed.set(i, [top, Math.max(Math.min(bottom, room), top + 1)]);
        }
        return new Map([...placed].map(([i, [top, bottom]]) => [i, [top, bottom - top]]));
    }

    /** Removes a window, leaving its cells empty. Returns its area, or `null`. */
    remove(key) {
        const idx = this.idx(key);
        if (idx === -1) {
            return null;
        }
        const [{ area }] = this.items.splice(idx, 1);
        if (this.pinned === key) {
            this.pinned = null;
        }
        this.normalize();
        return area;
    }

    /**
     * Sets a window's area, pushing overlapping windows in `dir`.
     *
     * Returns whether any window changed position or size.
     */
    setArea(key, area, dir) {
        const idx = this.idx(key);
        if (idx === -1) {
            return false;
        }

        const before = this.snapshot();
        this.items[idx].area = this.clampArea(area);
        this.settle([idx], dir);
        return this.finish(before);
    }

    /**
     * Sets the areas of several windows at once, given as `[key, area]` pairs, adding the ones
     * not in the grid yet, and pushes other overlapping windows in `dir`.
     *
     * The areas must not overlap each other. Returns whether any window changed position or size.
     */
    place(areas, dir = Right) {
        const before = this.snapshot();

        const pinned = [];
        for (const [key, given] of areas) {
            const area = this.clampArea(given);
            let idx = this.idx(key);
            if (idx === -1) {
                this.items.push({ key, area });
                idx = this.items.length - 1;
            } else {
                this.items[idx].area = area;
            }
            pinned.push(idx);
        }

        this.settle(pinned, dir);
        return this.finish(before);
    }

    /**
     * Resizes a window to `cols` × `rows`, keeping its top-left corner.
     *
     * Growing down pushes windows below it down; growing right pushes windows right.
     */
    resize(key, cols, rows) {
        const idx = this.idx(key);
        if (idx === -1) {
            return false;
        }

        const before = this.snapshot();

        this.items[idx].area = this.clampArea(this.items[idx].area.with({ rows }));
        this.settle([idx], Down);

        this.items[idx].area = this.clampArea(this.items[idx].area.with({ cols }));
        this.settle([idx], Right);

        return this.finish(before);
    }

    /**
     * Moves a window by one cell in `dir`.
     *
     * If the cells it moves into are occupied, it trades places with the windows there instead:
     * it jumps past them and they move into the space it left. Returns whether any window changed
     * position.
     */
    moveWindow(key, dir) {
        const idx = this.idx(key);
        if (idx === -1) {
            return false;
        }

        const area = this.items[idx].area;
        const [dx, dy] = { [Left]: [-1, 0], [Right]: [1, 0], [Up]: [0, -1], [Down]: [0, 1] }[dir];
        const target = area.shifted(dx, dy);
        if (target.row < 0 || target.bottom > this.rows) {
            return false;
        }

        const before = this.snapshot();

        // Blockers all touch the window's edge in `dir`, since they can't overlap the window.
        const blockers = [...this.items.keys()].filter(
            (i) => i !== idx && this.items[i].area.overlaps(target),
        );

        if (blockers.length === 0) {
            this.items[idx].area = target;
        } else {
            const blockerAreas = blockers.map((i) => this.items[i].area);
            let windowArea;
            let shift;
            switch (dir) {
                case Right: {
                    const end = Math.max(...blockerAreas.map((a) => a.right));
                    windowArea = area.with({ col: end - area.cols });
                    shift = [-area.cols, 0];
                    break;
                }
                case Left: {
                    const start = Math.min(...blockerAreas.map((a) => a.col));
                    windowArea = area.with({ col: start });
                    shift = [area.cols, 0];
                    break;
                }
                case Down: {
                    const end = Math.max(...blockerAreas.map((a) => a.bottom));
                    windowArea = area.with({ row: end - area.rows });
                    shift = [0, -area.rows];
                    break;
                }
                case Up: {
                    const start = Math.min(...blockerAreas.map((a) => a.row));
                    windowArea = area.with({ row: start });
                    shift = [0, area.rows];
                    break;
                }
            }

            this.items[idx].area = windowArea;
            for (const i of blockers) {
                this.items[i].area = this.items[i].area.shifted(shift[0], shift[1]);
            }

            // The blockers moved against `dir`, so anything they now overlap gets pushed that way
            // too.
            this.settle([...blockers, idx], opposite(dir));
        }

        return this.finish(before);
    }

    /**
     * Finishes a change that started from `before`, returning whether anything changed.
     *
     * With left gravity, column 0 is the left edge of the grid that windows pack against, so a
     * change that pushed a window past it doesn't happen at all. Without gravity, the grid goes on
     * to the left too.
     */
    finish(before) {
        if (this.gravity && this.items.some(({ area }) => area.col < 0)) {
            this.items = before;
            return false;
        }

        this.normalize();

        // Shifting every window by the same number of columns leaves the layout as it was, only
        // somewhere else on the grid, so it isn't a change. Like moving the leftmost window left
        // without gravity: collapsing the empty column it leaves pulls everything else along.
        const shiftedBy = (dx) =>
            this.items.length === before.length &&
            this.items.every(
                ({ key, area }, n) =>
                    key === before[n].key &&
                    area.equals(before[n].area.with({ col: before[n].area.col + dx })),
            );
        const dx =
            this.items.length > 0 && before.length > 0
                ? this.items[0].area.col - before[0].area.col
                : 0;
        if (dx !== 0 && shiftedBy(dx)) {
            this.items = before;
            return false;
        }

        return !sameItems(this.items, before);
    }

    /**
     * Columns of cells where windows start, left to right.
     *
     * These number the grid's columns for actions and IPC, like the columns of a strip.
     */
    columnStarts() {
        return [...new Set(this.items.map(({ area }) => area.col))].sort((a, b) => a - b);
    }

    /** Windows covering column of cells `col`, top to bottom, like the tiles of a column. */
    stack(col) {
        const stack = this.items.filter(({ area }) => area.col <= col && col < area.right);
        return sortBy(stack, ({ area }) => [area.row]).map(({ key }) => key);
    }

    /**
     * Finds the window to focus when moving from `key` in `dir`.
     *
     * `anchor` is the row (for left and right) or column (for up and down) that the user is
     * travelling along. It's clamped into the window's own span; `null` uses the window's top row
     * or left column.
     *
     * Among the windows past the edge in `dir`, the nearest one wins, so repeatedly moving in one
     * direction never skips a window. Windows overlapping the anchor break ties, then windows
     * overlapping the current window's span, then the distance from the anchor.
     */
    neighbor(key, dir, anchor = null) {
        return this.findNeighbor(key, dir, anchor, false);
    }

    /**
     * Like `neighbor`, but only finds windows that share rows (for left and right) or columns
     * (for up and down) with `key`, the way columns in a strip or tiles in a column are next to
     * each other.
     */
    adjacent(key, dir, anchor = null) {
        return this.findNeighbor(key, dir, anchor, true);
    }

    findNeighbor(key, dir, anchor, strict) {
        const area = this.area(key);
        if (area === null) {
            return null;
        }
        const [start, end] = area.crossSpan(dir);
        const along = clamp(anchor ?? start, start, end - 1);

        const candidates = [];
        for (const { key: other, area: a } of this.items) {
            if (other === key) {
                continue;
            }
            const gap = {
                [Right]: a.col - area.right,
                [Left]: area.col - a.right,
                [Down]: a.row - area.bottom,
                [Up]: area.row - a.bottom,
            }[dir];
            if (gap < 0) {
                continue;
            }

            const [s, e] = a.crossSpan(dir);
            let tier;
            if (s <= along && along < e) {
                tier = 0;
            } else if (s < end && start < e) {
                tier = 1;
            } else if (strict) {
                continue;
            } else {
                tier = 2;
            }
            const dist = along < s ? s - along : along >= e ? along - e + 1 : 0;

            candidates.push({ key: other, sortKey: [tier === 2 ? 1 : 0, gap, tier, dist, s] });
        }

        const best = minBy(candidates, (c) => c.sortKey);
        return best ? best.key : null;
    }

    /**
     * Resolves overlaps by pushing windows in `dir`.
     *
     * Windows at the indices in `pinned` never move, and must not overlap each other. A window
     * pushed off the top or bottom goes to the right of the window that pushed it instead,
     * keeping its rows.
     */
    settle(pinned, dir) {
        if (this.sweep(pinned, dir)) {
            // Make room for the windows that went to the right.
            this.sweep(pinned, Right);
        }
    }

    /**
     * Pushes windows in `dir` so that none overlap, keeping their order along `dir`.
     *
     * Going through the windows in order along `dir`, each one moves only as far as it has to to
     * clear the windows before it that share rows (or columns, going up or down) with it, and any
     * pinned window. So a window pushes the next one, which pushes the one after it.
     *
     * Returns whether a window was pushed off the top or bottom and went right instead.
     */
    sweep(pinned, dir) {
        const order = sortBy(
            [...this.items.keys()].filter((i) => !pinned.includes(i)),
            (i) => [this.along(i, dir), this.items[i].area.crossSpan(dir)[0], i],
        );

        const sharesLines = (a, b) => {
            const [s1, e1] = a.crossSpan(dir);
            const [s2, e2] = b.crossSpan(dir);
            return s1 < e2 && s2 < e1;
        };
        // Whether `a` reaches past where `b` ends along `dir`, and so has to move.
        const behind = (a, b) =>
            ({
                [Right]: a.col < b.right,
                [Left]: a.right > b.col,
                [Down]: a.row < b.bottom,
                [Up]: a.bottom > b.row,
            })[dir];
        // `a` moved just past `b` along `dir`.
        const past = (a, b) =>
            ({
                [Right]: () => a.with({ col: b.right }),
                [Left]: () => a.with({ col: b.col - a.cols }),
                [Down]: () => a.with({ row: b.bottom }),
                [Up]: () => a.with({ row: b.row - a.rows }),
            })[dir]();

        const placed = [];
        let wentRight = false;
        for (const i of order) {
            const orig = this.items[i].area;
            let area = orig;
            let pusher = null;

            // Stay after the windows that came before in these rows or columns. They only ever
            // moved further along `dir`, so this keeps the order.
            for (const j of placed) {
                const b = this.items[j].area;
                if (sharesLines(area, b) && behind(area, b)) {
                    area = past(area, b);
                    pusher = j;
                }
            }

            // Clear the pinned windows, which can be anywhere.
            for (;;) {
                const j = pinned.find((j) => area.overlaps(this.items[j].area));
                if (j === undefined) {
                    break;
                }
                area = past(area, this.items[j].area);
                pusher = j;
            }

            if (area.row < 0 || area.bottom > this.rows) {
                // Pushed off the top or bottom: go right of the pusher instead, in the same rows.
                this.items[i].area = orig.with({ col: this.items[pusher].area.right });
                wentRight = true;
                continue;
            }

            this.items[i].area = area;
            placed.push(i);
        }
        return wentRight;
    }

    /** Position of a window along `dir`; larger means further in that direction. */
    along(idx, dir) {
        const a = this.items[idx].area;
        return { [Right]: a.col, [Left]: -a.right, [Down]: a.row, [Up]: -a.bottom }[dir];
    }

    /**
     * Collapses columns that no window covers between windows, moving the windows right of them
     * left. With left gravity, slides windows left within their rows instead.
     */
    normalize() {
        if (this.gravity) {
            this.slideLeft();
            return;
        }

        // A window held by the pointer stays where it is until it's released.
        if (this.pinned !== null) {
            return;
        }

        // Positions don't depend on the windows: the leftmost window stays where it is, and so
        // does any space before it.
        if (this.items.length === 0) {
            return;
        }
        const min = Math.min(...this.items.map(({ area }) => area.col));
        const width = this.width() - min;

        const covered = new Array(width).fill(false);
        for (const { area } of this.items) {
            for (let c = area.col; c < area.right; c++) {
                covered[c - min] = true;
            }
        }

        // Number of uncovered columns before each column.
        const emptyBefore = [];
        let count = 0;
        for (const isCovered of covered) {
            emptyBefore.push(count);
            if (!isCovered) {
                count += 1;
            }
        }

        // A window covers contiguous columns, so none of its own columns collapse.
        for (const item of this.items) {
            item.area = item.area.with({ col: item.area.col - emptyBefore[item.area.col - min] });
        }
    }

    /**
     * Slides every window left within its rows until it touches another window or column 0.
     *
     * This leaves no fully empty columns either, since every window touches something on its
     * left all the way to column 0.
     *
     * A pinned window doesn't slide, but windows to its left can still push it right, the same
     * as they would push a window held by the pointer.
     */
    slideLeft() {
        const pinned = this.pinned === null ? -1 : this.idx(this.pinned);

        // Going left to right, every window to the left of the current one is already in its
        // final place. Windows only move left, except the pinned one, which only moves right, but
        // only as far as the windows before it in the order, so the order holds.
        const order = sortBy([...this.items.keys()], (i) => [
            this.items[i].area.col,
            this.items[i].area.row,
        ]);

        order.forEach((i, n) => {
            const area = this.items[i].area;
            let col = 0;
            for (const j of order.slice(0, n)) {
                const b = this.items[j].area;
                if (b.row < area.bottom && area.row < b.bottom) {
                    col = Math.max(col, b.right);
                }
            }
            if (i === pinned) {
                col = Math.max(col, area.col);
            }
            this.items[i].area = area.with({ col });
        });
    }

    /** Throws if the grid is in a state that its operations should never leave it in. */
    verifyInvariants() {
        const fail = (message) => {
            throw new Error(`grid invariant: ${message}`);
        };

        this.items.forEach(({ key, area: a }, i) => {
            if (!(a.cols >= 1 && a.rows >= 1)) fail(`empty area ${JSON.stringify(a)}`);
            if (!(a.row >= 0 && a.bottom <= this.rows))
                fail(`area outside rows ${JSON.stringify(a)}`);
            if (this.gravity && a.col < 0)
                fail(`area before column 0 with gravity ${JSON.stringify(a)}`);
            if (this.items.slice(0, i).some((other) => other.key === key)) fail("duplicate window");
            for (const { area: b } of this.items.slice(i + 1)) {
                if (a.overlaps(b))
                    fail(`overlapping areas ${JSON.stringify(a)} and ${JSON.stringify(b)}`);
            }
        });

        if (this.pinned !== null && this.idx(this.pinned) === -1) {
            fail("pinned window must be in the grid");
        }

        // No column is empty between the start of the grid with gravity, or the leftmost window
        // without, and the rightmost window. A pinned window can leave empty columns until it's
        // released.
        const start = this.gravity
            ? 0
            : this.items.length > 0
              ? Math.min(...this.items.map(({ area }) => area.col))
              : 0;
        for (let c = start; c < this.width(); c++) {
            if (
                this.pinned === null &&
                !this.items.some(({ area }) => area.col <= c && c < area.right)
            ) {
                fail(`empty column ${c}`);
            }
        }

        if (this.gravity) {
            for (const { key, area: a } of this.items) {
                if (key === this.pinned) {
                    continue;
                }
                const touches =
                    a.col === 0 ||
                    this.items.some(
                        ({ area: b }) => b.right === a.col && b.row < a.bottom && a.row < b.bottom,
                    );
                if (!touches) fail(`window could slide left ${JSON.stringify(a)}`);
            }
        }
    }
}

function sameItems(a, b) {
    return (
        a.length === b.length &&
        a.every(({ key, area }, n) => key === b[n].key && area.equals(b[n].area))
    );
}

/** Pixel geometry of the cell grid for a given view size. */
export class CellMetrics {
    /**
     * Computes cells that fill the view height with `rows` rows and are as close to square as
     * possible while fitting a whole multiple of `COLS_MULTIPLE` columns in the view width.
     *
     * Like the rows, the column count divides evenly into halves, thirds, quarters and sixths,
     * so windows sized by those proportions fit the view exactly. Cells may come out stretched,
     * but they're only a unit: windows span several of them.
     */
    constructor(viewSize, rows, gap) {
        const cellH = Math.max((viewSize.h - gap * (rows + 1)) / rows, 1);

        // n columns take n * cellW + (n + 1) * gap.
        const squareCols = (viewSize.w - gap) / (cellH + gap);
        const n = Math.max(round(squareCols / COLS_MULTIPLE) * COLS_MULTIPLE, COLS_MULTIPLE);
        const cellW = Math.max((viewSize.w - gap * (n + 1)) / n, 1);

        /** Cell width in logical pixels. */
        this.cellW = cellW;
        /** Cell height in logical pixels. */
        this.cellH = cellH;
        /** Gap between cells and around the edges. */
        this.gap = gap;
        /** Number of columns that exactly fill the view width. */
        this.colsPerView = n;
        /** Number of rows that exactly fill the view height. */
        this.rows = rows;
        Object.freeze(this);
    }

    /** Rectangle of an area, relative to the top-left corner of the strip, gaps included. */
    rect(area) {
        return {
            x: this.gap + area.col * (this.cellW + this.gap),
            y: this.gap + area.row * (this.cellH + this.gap),
            w: area.cols * this.cellW + (area.cols - 1) * this.gap,
            h: area.rows * this.cellH + (area.rows - 1) * this.gap,
        };
    }

    /**
     * Number of columns that fit in `proportion` of the view width; at least one.
     *
     * Rounds down so that windows sized by complementary proportions fit together.
     */
    colsForProportion(proportion) {
        return clamp(spanForProportion(proportion, this.colsPerView), 1, MAX_COLS);
    }

    /** Number of rows that fit in `proportion` of the view height; at least one. */
    rowsForProportion(proportion) {
        return clamp(spanForProportion(proportion, this.rows), 1, this.rows);
    }
}

/** Rounds down, allowing for proportions written with limited precision like 0.33333. */
function spanForProportion(proportion, total) {
    return toInt(Math.floor(proportion * total + 0.01));
}

/**
 * Number of cells to grow or shrink by for `amount`, where a cell takes up `cell`.
 *
 * Rounds to the nearest cell, but a nonzero amount changes the size by at least one cell.
 */
export function cellsForDelta(amount, cell) {
    const cells = round(amount / cell);
    return cells === 0 && amount !== 0 ? Math.sign(amount) : cells;
}

/** Scales a span of `n` cells out of `of` to a view `total` cells across. */
export function scaleSpan(n, of, total) {
    if (of === total || of <= 0) {
        return n;
    }
    return round((n * total) / of);
}

/**
 * Next span when cycling through presets: the smallest one larger than `current` going forwards,
 * or the largest one smaller going backwards, wrapping around.
 */
export function nextPresetSpan(current, spans, forwards) {
    const sorted = [...new Set(spans)].sort((a, b) => a - b);
    if (sorted.length === 0) {
        return current;
    }
    if (forwards) {
        return sorted.find((span) => span > current) ?? sorted[0];
    }
    return [...sorted].reverse().find((span) => span < current) ?? sorted[sorted.length - 1];
}

// =================================================================================================
// Part 2: the engine
// =================================================================================================

/** How many windows that left to float to remember the size of. */
const REMEMBERED_WINDOWS = 64;
/** Width of the windows of a group that aren't active, which show as slits of their middle. */
const SLIT_WIDTH = 40;
/** How much wider a slit gets under the pointer, towards the active window. */
const SLIT_PEEK = 16;
const SLIT_CORNER_RADIUS = 12;
/**
 * How far past its window the active window of a group is clipped, so that its border and shadow,
 * which bento draws outside the window, aren't cut off.
 */
const ACTIVE_CLIP_MARGIN = 64;
/** Corner radius of the hints. */
const HINT_CORNER_RADIUS = 8;
/** Diameter of the dots that split a window, and of the one under the pointer. */
const TARGET_DOT = 20;
const TARGET_DOT_ACTIVE = 28;
/** Thickness of the pills of seams and groups, and of the one picked or under the pointer. */
const TARGET_PILL = 8;
const TARGET_PILL_ACTIVE = 12;
/** Shortest and longest pill, which is otherwise a third of the edge it's on. */
const TARGET_PILL_MIN = 48;
const TARGET_PILL_MAX = 160;
/** How far inside a window the dots that split it are from its edges, at most. */
const TARGET_INSET = 40;
/** How close the pointer has to be to a target for a window to drop on it. */
const TARGET_REACH = 32;
/** Opacity of the targets that aren't picked or under the pointer. */
const TARGET_IDLE_OPACITY = 0.6;
const TARGET_OUTLINE = "#00000059";
/** How targets grow, shrink and fade: quickly, without overshooting. */
const TARGET_MOTION = { duration: 150, curve: "ease-out-cubic" };
/** How much of its speed a touchpad swipe keeps each millisecond, niri's `DECELERATION_TOUCHPAD`. */
const SWIPE_DECELERATION = 0.997;
/** How far the pointer goes from where a drag started before the window comes loose. */
const DRAG_LOOSE_DISTANCE = 256;
/** Opacity of a window that came loose in a drag. */
const DRAG_OPACITY = 0.75;
/**
 * Scrolling the view while a dragged window is near its left or right edge: how close to the edge
 * the pointer starts it, how long the pointer rests there first, the speed at the very edge in
 * px/s, and how often the view moves, in milliseconds.
 */
const EDGE_SCROLL_WIDTH = 30;
const EDGE_SCROLL_DELAY = 100;
const EDGE_SCROLL_SPEED = 1500;
const EDGE_SCROLL_TICK = 16;

/**
 * The grid of one workspace. The engine keeps one for every workspace, and each only knows its
 * own: moving a window to another workspace takes its item out of one and puts it in another.
 */
function createSpace(bento, ws) {
    // ---------------------------------------------------------------------------------------------
    // State
    // ---------------------------------------------------------------------------------------------

    // Every window is an item on the grid of its own, except for groups: a group is one item with
    // several windows, which share its area as a carousel. Items are the keys of the grid.
    //
    // An item also keeps the size the user or window rules chose, which carries over to grids
    // with different cells, like on another monitor:
    //
    // - `width` is niri's column width: `{ proportion }` of the view, or `{ fixed }` tile pixels.
    // - `fullWidth` is set by maximize-column. The window keeps its own width to come back to.
    // - `cols` and `rows` are spans that override the width and the full height: `{ preset }`
    //   from a window rule, or `{ cells: n, of }` when the window was resized on a grid that was
    //   `of` cells across. `null` follows the width, or takes the full height.

    /** Cell grid, with one item per window or group, made once the cells are known. */
    let grid;
    /** Items sorted top-left first by their place on the grid, see `sync`. */
    let items = [];
    /** Item with the focused window, or `null` when there are no windows. */
    let active = null;
    /** Row and column that directional focus is travelling along, while `anchor.item` is active. */
    let anchor = null;
    /** Item to go back to when `opened` closes, if focus didn't move in between. */
    let prevOnRemoval = null;
    /** Camera offset from `item` to go back to when it stops being fullscreen or maximized. */
    let restore = null;
    /** Ongoing pointer resize, with the grid as it was when it started. */
    let resize = null;
    /** Whether a swipe is moving the camera, which the space leaves alone until it ends. */
    let swiping = false;
    /** Speed to continue into the camera's animation, in px/s, while a swipe ends. */
    let cameraVelocity = 0;
    /**
     * The nodes that draw each group's carousel, by item key: `{ container, clips }`, with a box
     * that clips each window of the group, by window id, in the container.
     */
    const carousels = new Map();
    /** Id of the window whose slit is under the pointer. */
    let peeked = null;
    /** Boxes of carousels that are gone, which wait for the windows closing in them, see `drop`. */
    const leftovers = new Set();
    /** The nodes that highlight a picked window, and where a dragged window would land. */
    let hintNode = null;
    let dropNode = null;
    /** The targets drawn for stuffing or a drag, by key, see `drawTargets`. */
    const targetNodes = new Map();
    /**
     * The window being dragged over the workspace, by id, with what `dragOver` works out once
     * for it, the targets it shows and the one it's on.
     */
    let dragging = null;
    /**
     * The window held by the pointer in its place until it comes loose, `{ win, offset }`, which
     * is drawn `offset` away from its place, see `hold`.
     */
    let held = null;
    /** Windows picked for grouping, see `pickToGroup`, and the nodes that highlight them. */
    let groupPicks = [];
    const groupPickNodes = new Map();
    /**
     * What's drawn above the windows, in layers: the hints, the picks for grouping, then the
     * targets. It stays last in the tree, see `raiseOverlay`.
     */
    const overlay = bento.createNode("box");
    const hintLayer = bento.createNode("box");
    const pickLayer = bento.createNode("box");
    const targetLayer = bento.createNode("box");
    overlay.append(hintLayer);
    overlay.append(pickLayer);
    overlay.append(targetLayer);
    /** What the space told the outside about itself last, see `exposed()`. */
    let lastExposed = null;
    /** Size of windows that left to float, by window id, for when they're back. */
    const remembered = new Map();
    /**
     * Two-step action waiting for its second step: `{ action, first }`, with `first` the item
     * picked first, and for `stuff`, `seam`, the seam it would go into. Only lasts until the
     * action finishes or is cancelled; it isn't saved.
     */
    let picking = null;
    let nextItemId = 1;

    // View geometry, see `updateGeometry`.
    let viewSize;
    /** Part of the view not covered by panels. Maximized windows fill it. */
    let parentArea;
    /** Where tiles go: `parentArea` without the struts from the config. */
    let workingArea;
    let metrics;

    // The workspace's settings: the engine's, with what its monitor and its name set on top.
    const setting = (name) => ws.settings[name];
    /** Snaps a coordinate to physical pixels on the workspace's monitor. */
    const pixel = (value) => ws.monitor.round(value);

    updateGeometry();
    grid = new Grid(metrics.rows);
    grid.setGravity(gravityOption());

    function gravityOption() {
        return setting("gravity") !== false;
    }

    /**
     * Rows from the setting, as many as fit at `MIN_ROW_HEIGHT` on the working area. The default
     * always fits, so huge gaps don't take rows away from a grid that didn't ask for more.
     */
    function rowsOption() {
        const gap = ws.config.gaps;
        const fit = Math.floor((workingArea.h - gap) / (MIN_ROW_HEIGHT + gap));
        return Math.min(validRows(setting("rows")), Math.max(fit, DEFAULT_ROWS));
    }

    function updateGeometry() {
        viewSize = ws.monitor.size;
        parentArea = ws.monitor.workingArea;
        workingArea = ws.tilingArea;
        metrics = new CellMetrics(workingArea, rowsOption(), ws.config.gaps);
    }

    // ---------------------------------------------------------------------------------------------
    // Items and their sizes
    // ---------------------------------------------------------------------------------------------

    function makeItem(windows, intent) {
        return {
            /** Key of the item's carousel, see `flush`. */
            key: `area-${nextItemId++}`,
            windows,
            /** The bento group of the windows, when there are several, see `syncGroups`. */
            group: null,
            /** Index of the active window. */
            active: 0,
            width: intent.width,
            fullWidth: intent.fullWidth,
            cols: intent.cols,
            rows: intent.rows,
            fullscreen: false,
            maximized: false,
            /** Row to go back to when the item stops being fullscreen or maximized. */
            rowToRestore: null,
            /** Rows to go back to when the window stops being as tall as the grid. */
            restoreRows: null,
            /**
             * Rows the window was fitted to when the grid's row count changed, which stand for its
             * height until it's resized. `rows` keeps the height it was given, for the next change,
             * so going back to as many rows as before puts it back as it was.
             */
            fittedRows: null,
        };
    }

    // Window rules. A rule that no rule sets is left out of `rules`, so the setting of the same
    // name is the default, if there is one. `null` is a size left to the window.

    const rulesWidth = (rules) =>
        rules["default-width"] !== undefined ? rules["default-width"] : setting("default-width");
    const rulesHeight = (rules) => rules["default-height"] ?? null;

    /** Whether `item` is a group: several windows sharing its area. */
    function isGroup(item) {
        return item.windows.length > 1;
    }

    function intentOf(item) {
        return { width: item.width, fullWidth: item.fullWidth, cols: item.cols, rows: item.rows };
    }

    /** Size of a new window from the window rules and the config. */
    function intentForNewWindow(win) {
        const rules = win.rules;
        const defaultWidth = rulesWidth(rules);
        const defaultHeight = rulesHeight(rules);
        let width;
        if (defaultWidth) {
            width = widthFromPreset(defaultWidth, win.borders.w);
        } else if (win.size.w > 0) {
            // Like niri, a window without a default width keeps the width it opened with.
            width = { fixed: win.size.w };
        } else {
            width = { proportion: 0.5 };
        }
        return {
            width,
            // `open-maximized` opens the window as wide as the view, like `maximize-column`.
            fullWidth: rules["open-full-width"] === true,
            cols: null,
            rows: defaultHeight ? { preset: defaultHeight } : null,
        };
    }

    /** Size of a window that already has one, like from the engine before this one. */
    function intentForSize(win, size) {
        if (win.mode !== "normal" || !(size.w > 0 && size.h > 0)) {
            return intentForNewWindow(win);
        }
        return {
            width: { fixed: size.w },
            fullWidth: false,
            cols: null,
            rows: { cells: rowsForHeight(size.h), of: metrics.rows },
        };
    }

    /** Like niri, a fixed width is for the window, so the borders go on top of it for the tile. */
    function widthFromPreset(preset, borders) {
        return "proportion" in preset
            ? { proportion: preset.proportion }
            : { fixed: preset.fixed + borders };
    }

    function modeOf(item) {
        return item.fullscreen ? "fullscreen" : item.maximized ? "maximized" : "normal";
    }

    function itemOf(win) {
        if (!win) return null;
        return items.find((item) => item.windows.some((w) => w.id === win.id)) ?? null;
    }

    /** The item of `target`, for actions on a specific window, or the focused one. */
    function itemFor(target) {
        return target ? itemOf(target) : active;
    }

    function colsForWidth(width) {
        const m = metrics;
        const cols =
            "proportion" in width
                ? m.colsForProportion(width.proportion)
                : round((width.fixed + m.gap) / (m.cellW + m.gap));
        return clamp(cols, 1, MAX_COLS);
    }

    function colsForPreset(preset, borders) {
        return colsForWidth(widthFromPreset(preset, borders));
    }

    function rowsForHeight(height) {
        const m = metrics;
        return clamp(round((height + m.gap) / (m.cellH + m.gap)), 1, m.rows);
    }

    /** Like niri, a fixed height is for the window, so the borders go on top of it. */
    function rowsForPreset(preset, borders) {
        return "proportion" in preset
            ? metrics.rowsForProportion(preset.proportion)
            : rowsForHeight(preset.fixed + borders);
    }

    function colsForSpan(span, borders) {
        return "cells" in span
            ? clamp(scaleSpan(span.cells, span.of, metrics.colsPerView), 1, MAX_COLS)
            : colsForPreset(span.preset, borders);
    }

    function rowsForSpan(span, borders) {
        return "cells" in span
            ? clamp(scaleSpan(span.cells, span.of, metrics.rows), 1, metrics.rows)
            : rowsForPreset(span.preset, borders);
    }

    /** Grid size `[cols, rows]` for a size `intent` of a window with `borders`. */
    function spanOf(intent, borders) {
        const cols = intent.fullWidth
            ? metrics.colsPerView
            : intent.cols
              ? colsForSpan(intent.cols, borders.w)
              : colsForWidth(intent.width);
        const rows = intent.rows ? rowsForSpan(intent.rows, borders.h) : metrics.rows;
        return [cols, rows];
    }

    /**
     * Grid size `[cols, rows]` that an item should have, from the size of its window, and at
     * least as wide as its windows need.
     */
    function spanFor(item) {
        const [cols, rows] = spanOf(item, item.windows[0].borders);
        return [Math.max(cols, minCols(item)), Math.max(item.fittedRows ?? rows, minRows(item))];
    }

    /**
     * The size `win` needs, borders included: its minimum size, and once it has answered its
     * placement, the size it took if that's more than it was given, since some windows refuse
     * sizes without saying how small they can be.
     */
    function neededSize(win) {
        let w = win.minSize.w > 0 ? win.minSize.w + win.borders.w : 0;
        let h = win.minSize.h > 0 ? win.minSize.h + win.borders.h : 0;
        if (win.settled && win.rect !== null && win.mode === "normal") {
            if (win.size.w > win.rect.w) w = Math.max(w, win.size.w);
            if (win.size.h > win.rect.h) h = Math.max(h, win.size.h);
        }
        return { w, h };
    }

    /** Fewest cells, each `cell` long with `gap` between, that `length` fits in, from 1. */
    function cellsFor(length, cell, gap) {
        // A hair under, so that a length that fits exactly doesn't round up a cell.
        return Math.max(1, Math.ceil((length + gap) / (cell + gap) - 1e-6));
    }

    /**
     * Fewest columns the windows of `item` fit in, from the width they need, with the slits of a
     * group beside its active window.
     */
    function minCols(item) {
        const width = Math.max(0, ...item.windows.map((win) => neededSize(win).w));
        if (width === 0) {
            return 1;
        }
        const others = item.windows.length - 1;
        const slits = others * (SLIT_WIDTH + pixel(ws.config.gaps / 2));
        return Math.min(cellsFor(width + slits, metrics.cellW, metrics.gap), MAX_COLS);
    }

    /**
     * Grid size that an item takes in its sizing mode: its own size, or when fullscreen or
     * maximized, enough columns to cover its width and all rows.
     */
    function spanInMode(item) {
        const mode = modeOf(item);
        if (mode === "normal") {
            return spanFor(item);
        }
        const m = metrics;
        const width = mode === "fullscreen" ? viewSize.w : parentArea.w;

        // Cover the width and the gap after it, so that the next window starts past it.
        const cols = toInt(Math.ceil((width + m.gap) / (m.cellW + m.gap)));
        return [clamp(cols, 1, MAX_COLS), m.rows];
    }

    // ---------------------------------------------------------------------------------------------
    // From cells to pixels
    // ---------------------------------------------------------------------------------------------

    /** X of a grid column on the canvas. Column 0 starts at x = 0. */
    function gridX(col) {
        return pixel(col * (metrics.cellW + metrics.gap));
    }

    /** Tile geometry for an area: `y` relative to the top of the working area, and the size. */
    function cellGeometry(area) {
        const m = metrics;
        const rect = m.rect(area);

        // Round the edges rather than the sizes so that neighbors line up exactly.
        const left = gridX(area.col);
        const right = gridX(area.right) - m.gap;
        const top = pixel(rect.y);
        const bottom = pixel(rect.y + rect.h);

        // With gaps too large to fit the rows, cells bottom out at 1 px and the rows overflow.
        // Keep tiles within the working area like niri does.
        const maxH = Math.max(workingArea.h - m.gap * 2, 1);

        return {
            y: top,
            w: Math.max(right - left, 0),
            h: Math.max(Math.min(bottom - top, maxH), 0),
        };
    }

    /** Rect of an area on the canvas. */
    function areaRect(area) {
        const g = cellGeometry(area);
        return { x: gridX(area.col), y: workingArea.y + g.y, w: g.w, h: g.h };
    }

    function itemX(item) {
        return gridX(grid.area(item).col);
    }

    /**
     * Rect an item covers on the canvas: its cells, or when fullscreen or maximized, the view or
     * the area without panels at the x of its cells.
     */
    function itemRect(item) {
        const x = itemX(item);
        switch (modeOf(item)) {
            case "fullscreen":
                return { x, y: 0, w: viewSize.w, h: viewSize.h };
            case "maximized":
                return { x, y: parentArea.y, w: parentArea.w, h: parentArea.h };
            default:
                return areaRect(grid.area(item));
        }
    }

    /** Width of an item on screen, which the camera keeps in view. */
    function itemWidth(item) {
        return itemRect(item).w;
    }

    /** Rect of the windows of an item. A group's windows share it, see `carouselLayout`. */
    function windowRect(item) {
        return itemRect(item);
    }

    /** Area of `cols` × `rows` cells nearest to a window with its top-left corner at `x, y`. */
    function areaAt(x, y, cols, rows) {
        const m = metrics;
        const col = round(x / (m.cellW + m.gap));
        const row = clamp(round((y - workingArea.y - m.gap) / (m.cellH + m.gap)), 0, m.rows - rows);
        return new Area(col, row, cols, rows);
    }

    // ---------------------------------------------------------------------------------------------
    // Applying changes
    // ---------------------------------------------------------------------------------------------

    /**
     * Brings the items in line with the grid after it changed.
     *
     * Sorts them top-left first, so that the order is stable; nothing should rely on it meaning
     * anything spatial beyond that. And the grid has the final say on sizes: if a window's size
     * resolves to a different span than its area, the user resized it, so remember the new size.
     * Fullscreen and maximized windows take more space for the time being.
     */
    function sync() {
        sortBy(items, (item) => {
            const area = grid.area(item);
            return [area.col, area.row];
        });

        for (const item of items) {
            if (modeOf(item) !== "normal") {
                continue;
            }
            // Windows that can't be as small as their area grow it, pushing the others aside.
            const fewestCols = minCols(item);
            if (grid.area(item).cols < fewestCols) {
                grid.setArea(item, grid.area(item).with({ cols: fewestCols }), Right);
            }
            const fewestRows = minRows(item);
            const narrow = grid.area(item);
            if (narrow.rows < fewestRows) {
                // Down, or up from the bottom of the grid.
                const row = Math.min(narrow.row, metrics.rows - fewestRows);
                const dir = narrow.row === row ? Down : Up;
                grid.setArea(item, narrow.with({ row, rows: fewestRows }), dir);
            }
            const area = grid.area(item);
            const [cols, rows] = spanFor(item);
            if (area.cols !== cols) {
                item.fullWidth = false;
                item.cols = { cells: area.cols, of: metrics.colsPerView };
            }
            if (area.rows !== rows) {
                item.rows = { cells: area.rows, of: metrics.rows };
                item.fittedRows = null;
            }
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Drawing
    // ---------------------------------------------------------------------------------------------

    /** Highlights `rect` with a hint node of its own, or takes the hint away with `null`. */
    function showHint(slot, rect) {
        const node = slot === "pick" ? hintNode : dropNode;
        if (rect === null) {
            node?.remove();
            return;
        }
        const box =
            node ??
            bento.createNode("box", {
                cornerRadius: HINT_CORNER_RADIUS,
                transitions: { rect: "window-movement" },
            });
        if (slot === "pick") hintNode = box;
        else dropNode = box;
        box.set({ rect, background: setting("hint-color") });
        if (box.parent !== hintLayer) {
            hintLayer.append(box);
        }
        raiseOverlay();
    }

    /** Keeps what's drawn above the windows above them, and above windows that opened since. */
    function raiseOverlay() {
        if (ws.tree.children.at(-1) !== overlay) {
            ws.tree.append(overlay);
        }
    }

    /**
     * Where the windows of a group with several go, in their order: the active one as wide as the
     * area leaves after the slits of the others, which show their middle. Gives `{ slot, rect }`
     * for each, with `slot` the part of the area it shows in and `rect` the window's own, which is
     * the same size for every window of the group, so that activating one only moves it.
     */
    function carouselLayout(item, area) {
        const others = item.windows.length - 1;
        const gap = pixel(ws.config.gaps / 2);
        // Slits take at most half of the area.
        const slit = Math.max(0, Math.min(SLIT_WIDTH, pixel(area.w / 2 / others - gap)));
        const width = area.w - others * (slit + gap);
        let x = area.x;
        return item.windows.map((_, i) => {
            const slot = { x, y: area.y, w: i === item.active ? width : slit, h: area.h };
            x += slot.w + gap;
            // A slit shows the middle of its window.
            const left = i === item.active ? slot.x : pixel(slot.x + (slit - width) / 2);
            return { slot, rect: { x: left, y: area.y, w: width, h: area.h } };
        });
    }

    /**
     * Draws the carousels of the groups in `groups`, `{ item, area, places }` by item key, with
     * `places` from `carouselLayout`, or `null` while the group covers the view and only its
     * active window shows. Each window goes in a box that clips it to its slot, and windows whose
     * group is gone go back to the tree's root. Runs before the windows are placed, so that a box
     * can start from where its window was.
     */
    function drawCarousels(groups) {
        for (const box of leftovers) {
            drop(box);
        }

        for (const [key, { item, area, places }] of groups) {
            let carousel = carousels.get(key);
            if (carousel === undefined) {
                carousel = { container: bento.createNode("box"), clips: new Map() };
                carousels.set(key, carousel);
                // Below what's drawn above the windows.
                ws.tree.append(carousel.container, overlay.parent === ws.tree ? overlay : undefined);
            }
            const { container, clips } = carousel;
            for (const [id, clip] of clips) {
                if (!item.windows.some((win) => win.id === id)) {
                    drop(clip);
                    clips.delete(id);
                }
            }

            item.windows.forEach((win, i) => {
                let clip = clips.get(win.id);
                if (clip === undefined) {
                    clip = bento.createNode("box", {
                        clip: true,
                        transitions: { rect: "window-movement", cornerRadius: "window-movement" },
                        // From where the window was, so that it moves into its slot.
                        enter: win.rect === null ? {} : { rect: win.rect, cornerRadius: 0 },
                    });
                    clip.addEventListener("click", () => clickSlit(win));
                    clip.addEventListener("pointerenter", () => peek(win, true));
                    clip.addEventListener("pointerleave", () => peek(win, false));
                    clips.set(win.id, clip);
                    container.append(clip);
                }
                clip.append(win.node);

                const isActive = i === item.active;
                if (isActive || places === null) {
                    // Its border and shadow aren't cut, and it's below the slits that peek over it.
                    const shown = places === null ? area : places[i].slot;
                    const m = ACTIVE_CLIP_MARGIN;
                    clip.set({
                        rect: { x: shown.x - m, y: shown.y - m, w: shown.w + 2 * m, h: shown.h + 2 * m },
                        cornerRadius: 0,
                        interactive: false,
                    });
                    if (isActive && container.children[0] !== clip) {
                        container.append(clip, container.children[0]);
                    }
                } else {
                    const slot = { ...places[i].slot };
                    if (win.id === peeked) {
                        slot.w += SLIT_PEEK;
                        if (i > item.active) slot.x -= SLIT_PEEK;
                    }
                    clip.set({ rect: slot, cornerRadius: SLIT_CORNER_RADIUS, interactive: true });
                }
                // Clicks on a slit are the engine's, which activates its window.
                win.node.set({ input: isActive || places === null ? "app" : "engine" });
            });
        }

        for (const [key, { container }] of carousels) {
            if (!groups.has(key)) {
                drop(container);
                carousels.delete(key);
            }
        }
    }

    /**
     * Takes away a box of a carousel, putting the windows in it back in the tree's root, where the
     * carousel is. A window that's closing is still in it until the engine has been told, and
     * bento takes its node away, so the box waits in `leftovers` until then.
     */
    function drop(box) {
        const windows = (node) =>
            node.kind === "window" ? [node] : node.children.flatMap((child) => windows(child));
        let closing = false;
        for (const node of windows(box)) {
            if (itemOf(node.window) === null) {
                closing = true;
            } else {
                unclip(node.window);
            }
        }
        if (closing) {
            // It mustn't take clicks meanwhile.
            box.set({ interactive: false });
            for (const child of box.children) {
                if (child.kind === "box") child.set({ interactive: false });
            }
            leftovers.add(box);
        } else {
            leftovers.delete(box);
            box.remove();
        }
    }

    /** Puts a window that's in a carousel back in the tree's root, where its carousel is. */
    function unclip(win) {
        const clip = win.node.parent;
        if (clip === ws.tree || clip === null) {
            return;
        }
        win.node.set({ input: "app" });
        const carousel = clip.parent;
        ws.tree.append(win.node, carousel?.parent === ws.tree ? carousel : undefined);
    }

    /** Clicking a slit activates its window. */
    function clickSlit(win) {
        if (itemOf(win) !== null) {
            peeked = null;
            activateWindow(win);
            flush();
        }
    }

    /** The pointer went over a slit, or off it, which then shows more of its window. */
    function peek(win, over) {
        const now = over ? win.id : peeked === win.id ? null : peeked;
        if (now !== peeked) {
            peeked = now;
            flush();
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Groups
    // ---------------------------------------------------------------------------------------------
    //
    // The `group` action picks windows while the keys held for it stay down, see `pickToGroup`
    // in the engine, and the space highlights the ones on its workspace and groups them.

    /** Where `win` of `item` shows: its slit, or the item's rect. */
    function shownRect(item, win) {
        const rect = windowRect(item);
        if (item.windows.length < 2 || modeOf(item) !== "normal") {
            return rect;
        }
        return carouselLayout(item, rect)[item.windows.indexOf(win)].slot;
    }

    /** Highlights the windows picked for grouping, where they show. */
    function drawGroupPicks() {
        const ids = new Set();
        for (const win of groupPicks) {
            const item = itemOf(win);
            if (item === null) continue;
            ids.add(win.id);
            let node = groupPickNodes.get(win.id);
            if (node === undefined) {
                node = bento.createNode("box", {
                    cornerRadius: HINT_CORNER_RADIUS,
                    transitions: { rect: "window-movement", opacity: TARGET_MOTION },
                    enter: { opacity: 0 },
                });
                groupPickNodes.set(win.id, node);
                pickLayer.append(node);
            }
            node.set({ rect: shownRect(item, win), background: setting("hint-color") });
        }
        for (const [id, node] of groupPickNodes) {
            if (!ids.has(id)) {
                node.remove();
                groupPickNodes.delete(id);
            }
        }
        raiseOverlay();
    }

    /**
     * Groups `others` with `first`, where `first` is: they join its group, or make one with it,
     * after its windows, leaving their own. The focused window stays focused.
     */
    function gather(first, others) {
        const into = itemOf(first);
        const joining = others.filter((win) => {
            const item = itemOf(win);
            return item !== null && item !== into && modeOf(item) === "normal";
        });
        if (into === null || modeOf(into) !== "normal" || joining.length === 0) {
            return false;
        }
        const focused = active?.windows[active.active] ?? null;
        return changeGrid(() => {
            for (const win of joining) {
                const item = itemOf(win);
                if (item.windows.length > 1) {
                    removeMember(item, win);
                } else {
                    takeItem(item);
                }
                into.windows.push(win);
            }
            if (focused !== null && into.windows.includes(focused)) {
                into.active = into.windows.indexOf(focused);
                active = into;
            }
            return true;
        });
    }

    /** Takes `win` out of its group, beside it to the right. */
    function leaveGroup(win) {
        const item = itemOf(win);
        if (item === null || item.windows.length < 2) {
            return false;
        }
        return changeGrid(() => expelMember(item, item.windows.indexOf(win), Right));
    }
    //
    // The windows of an item are a group in bento, so that native group actions and the engine's
    // own grouping are the same thing.

    /** Makes bento's groups match the items with several windows: one group for each. */
    function syncGroups() {
        for (const item of items) {
            const wins = item.windows;
            if (wins.length < 2) {
                item.group = null;
                continue;
            }
            const activeWin = wins[item.active];
            let group = activeWin.group;
            const matches =
                group !== null &&
                group.windows.length === wins.length &&
                wins.every((win) => win.group === group);
            if (!matches) {
                group = bento.createGroup(wins, activeWin);
            } else if (group.active !== activeWin) {
                group.activate(activeWin);
            }
            item.group = group;
        }
        // Groups that aren't one item's windows end, if all of their windows are on this grid.
        const wanted = new Set(items.map((item) => item.group).filter((group) => group !== null));
        for (const item of items) {
            for (const win of item.windows) {
                const group = win.group;
                if (
                    group !== null &&
                    !wanted.has(group) &&
                    group.windows.every((other) => itemOf(other) !== null)
                ) {
                    group.dissolve();
                }
            }
        }
    }

    /**
     * Makes the grid show `group` the way it is: its windows as one item, the one of its active
     * window, with the group's active window active. Returns whether anything changed.
     */
    function matchGroup(group) {
        const item = itemOf(group.active);
        if (item === null) {
            return false;
        }
        const wins = group.windows.filter((win) => itemOf(win) !== null);
        if (wins.length < 2) {
            return false;
        }

        const before = JSON.stringify([item.windows.map((win) => win.id), item.active]);
        const same =
            item.windows.length === wins.length && item.windows.every((win) => wins.includes(win));
        if (!same) {
            // Windows of the group that are elsewhere join this item.
            for (const win of wins) {
                if (item.windows.includes(win)) continue;
                const other = itemOf(win);
                if (other.windows.length > 1) {
                    removeMember(other, win);
                } else {
                    const wasActive = other === active;
                    takeItem(other);
                    if (wasActive) active = item;
                }
                item.windows.push(win);
            }
            // Windows that left the group go beside the area, in areas of their own.
            for (const win of [...item.windows]) {
                if (wins.includes(win)) continue;
                expelMember(item, item.windows.indexOf(win), Right);
            }
        }
        item.group = group;
        item.active = item.windows.indexOf(group.active);
        const after = JSON.stringify([item.windows.map((win) => win.id), item.active]);
        if (before === after) {
            return false;
        }
        stopResizeFor(item);
        sync();
        if (active !== null) {
            cameraToItem(active);
        }
        return true;
    }

    /** A group went away: its windows split into a stack, unless it was down to one. */
    function dropGroup(group) {
        const item = items.find((other) => other.group === group);
        if (item === undefined) {
            return false;
        }
        item.group = null;
        if (item.windows.length < 2 || item.windows.some((win) => win.group !== null)) {
            return false;
        }
        // Splitting the group focuses the area of its active window; keep the focus.
        const focused = active;
        stopResizeFor(item);
        splitGroup(item);
        if (focused !== null && focused !== item) {
            active = focused;
        }
        sync();
        return true;
    }

    // ---------------------------------------------------------------------------------------------
    // Applying changes
    // ---------------------------------------------------------------------------------------------

    /**
     * Tells bento where every window goes, how it's sized, whether it shows and what has focus.
     *
     * Runs after every call that can change something. It only places windows that move, so the
     * others stay still.
     */
    function flush(animate = true) {
        // Highlight the window picked first for a two-step action, or for `stuff`, where it would
        // go.
        if (picking !== null && !items.includes(picking.first)) {
            picking = null;
        }
        if (picking?.action === "stuff") {
            checkTarget();
        }
        showHint("pick", picking === null ? null : itemRect(picking.first));

        // Groups show as a carousel, except while they cover the view.
        const groups = new Map();
        for (const item of items) {
            if (item.windows.length > 1) {
                const area = windowRect(item);
                const places = modeOf(item) === "normal" ? carouselLayout(item, area) : null;
                groups.set(item.key, { item, area, places });
            }
        }
        drawCarousels(groups);

        for (const item of items) {
            const rect = windowRect(item);
            const mode = modeOf(item);
            const places = groups.get(item.key)?.places ?? null;
            item.windows.forEach((win, i) => {
                // A window that was a slit on another workspace takes the pointer again.
                if (!groups.has(item.key) && win.node.props.input === "engine") {
                    win.node.set({ input: "app" });
                }
                win.setMode(mode);
                win.setVisible(places !== null || i === item.active);
                const at = places?.[i].rect ?? rect;
                if (held?.win === win) {
                    // It follows the pointer at once.
                    const { x, y } = held.offset;
                    win.place({ ...at, x: at.x + x, y: at.y + y }, { animate: false });
                } else {
                    win.place(at, { animate });
                }
            });
        }
        syncGroups();

        // What's drawn above the windows follows them. A drag works out its targets again on its
        // next move, since the layout may have changed.
        if (dragging !== null) {
            dragging.all = null;
        }
        const stuffing = picking?.action === "stuff" ? picking : null;
        drawTargets(
            dragging?.targets ?? (stuffing === null ? [] : stuffTargets(stuffing.first)),
            dragging?.current ?? stuffing?.target ?? null,
        );
        drawGroupPicks();

        const focus = active ? active.windows[active.active] : null;
        if (focus !== null && ws.focused !== focus) {
            focus.focus();
            // Draw the focused window above any it overlaps, like a window too big for its
            // cells.
            focus.raise();
        }

        const exposedNow = JSON.stringify(exposed());
        if (exposedNow !== lastExposed) {
            lastExposed = exposedNow;
            bento.stateChanged();
        }
    }

    /** The space's state for those reading it from outside. */
    function exposed() {
        return {
            active: active === null ? null : active.windows[active.active].id,
            rows: grid.rows,
            colsPerView: metrics.colsPerView,
            items: items.map((item) => ({
                windows: item.windows.map((win) => win.id),
                active: item.windows[item.active].id,
                area: grid.area(item).toJSON(),
                grouped: isGroup(item),
                mode: modeOf(item),
            })),
        };
    }

    /** Wraps an engine call so that bento gets what it changed. */
    function changes(call) {
        return (...args) => {
            const result = call(...args);
            flush();
            return result;
        };
    }

    // ---------------------------------------------------------------------------------------------
    // The camera
    // ---------------------------------------------------------------------------------------------
    //
    // Like niri, the camera position for a window is worked out as an offset from the window's x,
    // with `computeFit` keeping it in view and `computeCentered` centering it.

    function isCentering() {
        return (
            setting("center-focused-window") === "always" ||
            (setting("always-center-single-window") && isSingleColumn())
        );
    }

    /**
     * Whether no two windows are side by side, like a single column in niri.
     *
     * Windows stacked on top of each other count as a single column even if their widths differ,
     * as long as some column of cells runs through all of them.
     */
    function isSingleColumn() {
        if (grid.length === 0) {
            return true;
        }
        const left = Math.max(...grid.items.map(({ area }) => area.col));
        const right = Math.min(...grid.items.map(({ area }) => area.right));
        return left < right;
    }

    /** Offset from `x` of the camera that keeps a window at `x` of `width` in view. */
    function computeFit(targetX, x, width, mode) {
        if (mode === "fullscreen") {
            return 0;
        }
        const [area, padding] =
            mode === "maximized" ? [parentArea, 0] : [workingArea, ws.config.gaps];
        const cur = (targetX ?? ws.camera.x) + area.x;

        // Non-fullscreen windows are always offset at least by the working area position.
        return computeNewViewOffset(cur, area.w, x, width, padding) - area.x;
    }

    /** Offset from `x` of the camera that centers a window at `x` of `width`. */
    function computeCentered(targetX, x, width, mode) {
        if (mode === "fullscreen") {
            return computeFit(targetX, x, width, mode);
        }
        const area = mode === "maximized" ? parentArea : workingArea;

        // Windows wider than the view are left-aligned (the fit code can deal with that).
        if (area.w <= width) {
            return computeFit(targetX, x, width, mode);
        }
        return -(area.w - width) / 2 - area.x;
    }

    function fitOffset(targetX, item) {
        return computeFit(targetX, itemX(item), itemWidth(item), modeOf(item));
    }

    function centeredOffset(targetX, item) {
        return computeCentered(targetX, itemX(item), itemWidth(item), modeOf(item));
    }

    /**
     * Camera offset from `item` for focusing it, coming from `prev`, following the config's
     * centering.
     */
    function viewOffsetFor(targetX, item, prev) {
        if (isCentering()) {
            return centeredOffset(targetX, item);
        }
        if (setting("center-focused-window") !== "on-overflow" || prev === null || prev === item) {
            return fitOffset(targetX, item);
        }

        // Always take the window next to the target on the side we're coming from as the source.
        // Moving up or down within the same columns of cells doesn't need any centering.
        const x = itemX(item);
        const right = x + itemWidth(item);
        const prevX = itemX(prev);
        const prevRight = prevX + itemWidth(prev);
        let dir;
        if (right <= prevX) {
            dir = Right;
        } else if (prevRight <= x) {
            dir = Left;
        } else {
            return fitOffset(targetX, item);
        }

        const source = grid.adjacent(item, dir, null);
        if (source === null) {
            return fitOffset(targetX, item);
        }
        const sourceX = itemX(source);
        const sourceRight = sourceX + itemWidth(source);
        const total = Math.max(right, sourceRight) - Math.min(x, sourceX) + ws.config.gaps * 2;

        // If it fits together, do a normal fit, otherwise center the new window.
        return total <= workingArea.w ? fitOffset(targetX, item) : centeredOffset(targetX, item);
    }

    /** Moves the camera, unless a swipe is doing it. */
    function moveCamera(to, opts = {}) {
        if (!swiping) {
            ws.camera.move(to, { velocity: cameraVelocity, ...opts });
        }
    }

    /** Moves the camera to `x`, unless it's going there already. */
    function moveCameraTo(x) {
        if (Math.abs(x - ws.camera.x) < 1 / ws.monitor.scale) {
            return;
        }
        moveCamera({ x });
    }

    /** Scrolls to `item` if it isn't in view, or centers it, depending on the config. */
    function cameraToItem(item, prev = null) {
        moveCameraTo(itemX(item) + viewOffsetFor(null, item, prev));
    }

    // ---------------------------------------------------------------------------------------------
    // Focus
    // ---------------------------------------------------------------------------------------------

    /** Focuses `item`, scrolling to it from the item that had focus before. */
    function activateItem(item) {
        if (active === item) {
            return;
        }
        cameraToItem(item, active);
        active = item;

        // A different window got focus.
        prevOnRemoval = null;
        restore = null;
        stopResize();
    }

    function activateMember(item, idx) {
        if (item.active === idx) {
            return false;
        }
        item.active = idx;
        return true;
    }

    function activateWindow(win) {
        const item = itemOf(win);
        if (item === null) {
            return;
        }
        activateMember(
            item,
            item.windows.findIndex((w) => w.id === win.id),
        );
        activateItem(item);
    }

    /** The focused item with the row and column of cells that focus is travelling along. */
    function focusLines() {
        if (active === null) {
            return null;
        }
        const area = grid.area(active);
        const a = anchor?.item === active ? anchor : null;
        return { item: active, row: a?.row ?? area.row, col: a?.col ?? area.col };
    }

    /**
     * Focuses the nearest window in `dir`, or with `adjacentOnly`, only one sharing rows or
     * columns of cells with the focused window.
     */
    function focusGrid(dir, adjacentOnly = false) {
        if (active === null) {
            return false;
        }
        const area = grid.area(active);
        const a = anchor?.item === active ? anchor : null;
        const row = a?.row ?? null;
        const col = a?.col ?? null;

        const along = isHorizontal(dir) ? row : col;
        const target = adjacentOnly
            ? grid.adjacent(active, dir, along)
            : grid.neighbor(active, dir, along);
        if (target === null) {
            return false;
        }
        const t = grid.area(target);

        // Keep travelling along the same row or column, and remember which side of the new window
        // we entered from.
        const lines = {
            [Right]: [row ?? area.row, t.col],
            [Left]: [row ?? area.row, t.right - 1],
            [Down]: [t.row, col ?? area.col],
            [Up]: [t.bottom - 1, col ?? area.col],
        }[dir];

        activateItem(target);
        anchor = { item: target, row: lines[0], col: lines[1] };
        return true;
    }

    /** Activates the window of the focused group towards `dir`, left or right, if there's one. */
    function focusMember(dir) {
        if (active === null) {
            return false;
        }
        const idx = active.active + (dir === Right ? 1 : -1);
        return idx >= 0 && idx < active.windows.length && activateMember(active, idx);
    }

    /** Focuses the window towards `dir`, left or right: in the focused group, or on the grid. */
    function focusSideways(dir) {
        return focusMember(dir) || focusGrid(dir);
    }

    /**
     * Focuses the window below that shares columns of cells with the focused one, like the tile
     * below in a niri column, rather than any window further down. For actions that do something
     * else when there's no window below.
     */
    function focusDownAdjacent() {
        return focusGrid(Down, true);
    }

    function focusUpAdjacent() {
        return focusGrid(Up, true);
    }

    /** Focuses `target`, travelling along `row` and `col` where it covers them. */
    function focusGridWindow(target, row, col) {
        const area = grid.area(target);
        activateItem(target);
        anchor = {
            item: target,
            row: clamp(row, area.row, area.bottom - 1),
            col: clamp(col, area.col, area.right - 1),
        };
    }

    /** Focuses the leftmost or rightmost window in the row that focus is travelling along. */
    function focusGridEnd(last) {
        const lines = focusLines();
        if (lines === null) {
            return false;
        }
        const inRow = grid.items.filter(
            ({ area }) => area.row <= lines.row && lines.row < area.bottom,
        );
        const target = last
            ? maxBy(inRow, ({ area }) => [area.right, -area.row])
            : minBy(inRow, ({ area }) => [area.col, area.row]);
        if (target === null) {
            return false;
        }
        const before = active;
        focusGridWindow(target.key, lines.row, last ? target.area.right - 1 : target.area.col);
        return active !== before;
    }

    /**
     * Windows in the stack along column of cells `col`, top to bottom, with a group's in order, as
     * `[item, index in the item]`.
     */
    function stackTiles(col) {
        return grid.stack(col).flatMap((item) => item.windows.map((_, idx) => [item, idx]));
    }

    /**
     * Focuses a window in the stack along the column of cells that focus is travelling along,
     * counting a group's windows, at the index that `pick` returns for the stack's length.
     */
    function focusInStack(pick) {
        const lines = focusLines();
        if (lines === null) {
            return false;
        }
        const stack = stackTiles(lines.col);
        if (stack.length === 0) {
            return false;
        }

        const [target, idx] = stack[pick(stack.length)];
        const before = active.windows[active.active];
        const area = grid.area(target);
        focusGridWindow(target, clamp(lines.row, area.row, area.bottom - 1), lines.col);
        activateMember(active, idx);
        return active.windows[active.active] !== before;
    }

    /**
     * Window in grid column `index`, counting from 1 like the actions do: the one in the row that
     * focus is travelling along, or the top one. Indices past the end give the last column.
     */
    function gridColumnWindow(index) {
        const lines = focusLines();
        if (lines === null) {
            return null;
        }
        const starts = grid.columnStarts();
        const n = Number.isFinite(index) ? toInt(index) : 1;
        const start = starts[clamp(n - 1, 0, starts.length - 1)];

        const stack = grid.stack(start);
        const inRow = stack.find((item) => {
            const area = grid.area(item);
            return area.row <= lines.row && lines.row < area.bottom;
        });
        return inRow ?? stack[0] ?? null;
    }

    function focusColumn(index) {
        const target = gridColumnWindow(index);
        if (target === null) {
            return false;
        }
        const before = active;
        focusGridWindow(target, focusLines().row, grid.area(target).col);
        return active !== before;
    }

    // ---------------------------------------------------------------------------------------------
    // Adding and removing windows
    // ---------------------------------------------------------------------------------------------

    function addWindow(win, how) {
        // Windows coming back from floating keep the size they had, and windows that were on the
        // workspace before this engine keep theirs.
        const saved = remembered.get(win.id) ?? null;
        remembered.delete(win.id);
        let intent = saved ?? intentForNewWindow(win);
        if (saved === null && how.reason === "adopt" && how.rect) {
            intent = intentForSize(win, how.rect);
        }

        const item = makeItem([win], intent);
        item.fullscreen = win.mode === "fullscreen";
        item.maximized = win.mode === "maximized" || (item.fullscreen && saved?.maximized === true);

        const wasEmpty = items.length === 0;
        const [cols, rows] = spanFor(item);

        if (how.rect && (how.reason === "tile" || how.reason === "adopt")) {
            // A window that stops floating goes to the cells under where it was, at its size from
            // the last time it was tiled; one from the engine before this one, at its own size.
            grid.place([[item, areaAt(how.rect.x, how.rect.y, cols, rows)]]);
        } else {
            // New windows open right of the focused one, or of the window they belong to, lined
            // up with its top row, pushing the windows in the way to the right.
            const after = itemOf(how.nextTo) ?? active;
            grid.insertAfter(item, after, cols, rows);
        }

        items.push(item);
        finishAdd(item, wasEmpty, how.activate);
    }

    /** Adds `win` to the group of a `"member"` target, at its place among the group's windows. */
    function joinGroup(win, target, activate) {
        const { item, index } = target;
        item.windows.splice(index, 0, win);
        if (activate) {
            item.active = index;
            active = item;
        } else if (index <= item.active) {
            item.active += 1;
        }
        sync();
        if (activate) {
            cameraToItem(item);
        }
    }

    /** Settles a new item that's on the grid: its mode, and focus and the camera if it activates. */
    function finishAdd(item, wasEmpty, activate) {
        sync();

        // A window that is already fullscreen or maximized pushes the others aside right away.
        if (modeOf(item) !== "normal") {
            fitToMode(item);
        }

        if (wasEmpty) {
            // The first window on an empty workspace, focused or not: whatever camera position was
            // left over doesn't matter, so jump to where it would be for this window.
            const x = itemX(item);
            moveCamera({ x: x + viewOffsetFor(x, item, null) }, { animate: false });
        }

        if (!activate) {
            if (active === null) {
                active = item;
            }
            return;
        }

        const prev = wasEmpty ? null : { opened: item, prev: active };
        activateItem(item);
        prevOnRemoval = prev;
    }

    /**
     * Takes the item of `target`, or the focused one, off the grid for another workspace, with
     * what `putIn` needs to give it its size and group back there.
     */
    function takeOut(target) {
        const item = itemFor(target);
        if (item === null) {
            return null;
        }
        const out = {
            windows: [...item.windows],
            member: item.active,
            fullscreen: item.fullscreen,
            intent: { ...intentOf(item), maximized: item.maximized },
        };
        // The group is made again where the item lands, and so is its carousel.
        item.windows.forEach(unclip);
        item.group?.dissolve();
        item.group = null;
        removeItem(item);
        return out;
    }

    /** Puts what `takeOut` took on this grid, right of the focused window, at its size. */
    function putIn(out, activate) {
        const item = makeItem(out.windows, out.intent);
        item.active = out.member;
        item.fullscreen = out.fullscreen;
        item.maximized = out.intent.maximized;

        const wasEmpty = items.length === 0;
        const [cols, rows] = spanFor(item);
        grid.insertAfter(item, active, cols, rows);
        items.push(item);
        finishAdd(item, wasEmpty, activate);
    }

    function removeWindow(win, how) {
        const item = itemOf(win);
        if (item === null) {
            return;
        }

        // A window that floats keeps its size for when it's tiled again.
        if (how.reason === "float") {
            remember(win.id, { ...intentOf(item), maximized: item.maximized });
        }
        if (resize?.win.id === win.id) {
            stopResize();
        }
        if (held?.win === win) {
            held = null;
        }

        if (item.windows.length > 1) {
            removeMember(item, win);
        } else {
            removeItem(item);
        }
    }

    function remember(id, intent) {
        remembered.delete(id);
        remembered.set(id, intent);
        if (remembered.size > REMEMBERED_WINDOWS) {
            remembered.delete(remembered.keys().next().value);
        }
    }

    /** Removes a window from a group, which keeps its cells, so nothing else moves. */
    function removeMember(item, win) {
        const idx = item.windows.findIndex((w) => w.id === win.id);
        item.windows.splice(idx, 1);
        if (idx < item.active || item.active === item.windows.length) {
            item.active -= 1;
        }
    }

    /**
     * Removes an item, which leaves a hole on the grid, collapses columns of cells that became
     * empty, and lets gravity pull windows left. The camera stays still, so the windows that move
     * slide into place, unless the focused window would leave the view.
     */
    function removeItem(item) {
        const before = grid.clone();
        const wasActive = item === active;

        const idx = items.indexOf(item);
        items.splice(idx, 1);
        const neighbor = items[Math.min(idx, items.length - 1)] ?? null;
        grid.remove(item);
        sync();

        if (resize?.item === item) {
            resize = null;
        }

        const prev = prevOnRemoval;
        prevOnRemoval = null;

        if (items.length === 0) {
            active = null;
            anchor = null;
            restore = null;
            return;
        }

        if (!wasActive) {
            // Keep going back to the previous window, unless that's the one that was removed.
            if (prev !== null && prev.prev !== item) {
                prevOnRemoval = prev;
            }

            // Gravity may have pulled the focused window out of view.
            cameraToItem(active);
            return;
        }

        restore = null;

        // Go back to the window that this one was opened from, if there were no focus changes
        // in-between. The view only scrolls if that window isn't in view.
        if (prev !== null && prev.opened === item && items.includes(prev.prev)) {
            active = prev.prev;
            cameraToItem(active);
            return;
        }

        // Otherwise, go to a neighbor of the removed window.
        const a = anchor?.item === item ? anchor : null;
        active = removalFallback(before, item, a) ?? neighbor;
        cameraToItem(active);
    }

    /**
     * Item to focus after removing the focused `removed` from `before`.
     *
     * Prefers the window below or above, like the tile below or above in a niri column, then the
     * one to the right or left, like the next or previous column.
     */
    function removalFallback(before, removed, a) {
        const row = a?.row ?? null;
        const col = a?.col ?? null;
        for (const [dir, along] of [
            [Down, col],
            [Up, col],
            [Right, row],
            [Left, row],
        ]) {
            const found = before.adjacent(removed, dir, along);
            if (found !== null) return found;
        }
        for (const [dir, along] of [
            [Right, row],
            [Left, row],
        ]) {
            const found = before.neighbor(removed, dir, along);
            if (found !== null) return found;
        }
        return null;
    }

    /**
     * Takes an item off the grid without the focus and camera handling of removing a window, for
     * its windows to go to another item. Keeps the same item focused if it can.
     */
    function takeItem(item) {
        const keep = active;
        items.splice(items.indexOf(item), 1);
        grid.remove(item);
        stopResizeFor(item);
        active = items.includes(keep) ? keep : (items[0] ?? null);
        prevOnRemoval = null;
    }

    /** Adds a new item with `win`, sized like `from`, at `area` on the grid, pushing others. */
    function putItem(win, from, area) {
        const item = makeItem([win], intentOf(from));
        items.push(item);
        grid.insert(item, area);
        return item;
    }

    // ---------------------------------------------------------------------------------------------
    // Moving windows
    // ---------------------------------------------------------------------------------------------

    /** Syncs items after moving the focused window, then scrolls to it if it went out of view. */
    function finishMove() {
        sync();
        cameraToItem(active);
    }

    /** Moves the focused window by one cell in `dir`, swapping with windows it runs into. */
    function moveGrid(dir) {
        if (active === null || !grid.moveWindow(active, dir)) {
            return false;
        }
        finishMove();
        return true;
    }

    /** Moves the focused window towards `dir`, left or right, among the windows of its group. */
    function moveMember(dir) {
        if (active === null) {
            return false;
        }
        const from = active.active;
        const to = from + (dir === Right ? 1 : -1);
        if (to < 0 || to >= active.windows.length) {
            return false;
        }
        [active.windows[from], active.windows[to]] = [active.windows[to], active.windows[from]];
        active.active = to;
        return true;
    }

    /**
     * Moves the focused window to the column of cells from `place(area)`, which also gives the
     * direction to push others in.
     */
    function moveToColumn(place) {
        if (active === null) {
            return false;
        }
        const area = grid.area(active);
        const [col, dir] = place(area);
        if (col === area.col) {
            return false;
        }

        let moved = grid.setArea(active, area.with({ col }), dir);

        // Pushing left can run into the left edge of the grid. Push right instead, from the same
        // place.
        if (!moved && dir === Left) {
            moved = grid.setArea(active, area.with({ col: Math.max(col, 0) }), Right);
        }
        finishMove();
        return moved;
    }

    /** Moves the focused window to where the window in grid column `index` is. */
    function moveToIndex(index) {
        const target = gridColumnWindow(index);
        if (target === null) {
            return false;
        }
        const t = grid.area(target);
        return moveToColumn((area) =>
            t.col <= area.col
                ? // Take the target's place and push it right.
                  [t.col, Right]
                : // Line up with the target's right edge and push it left.
                  [t.right - area.cols, Left],
        );
    }

    /**
     * Applies a grid change from `change`, if it returns true, scrolling to the focused window if
     * it went out of view.
     */
    function changeGrid(change) {
        if (!change()) {
            return false;
        }
        if (active !== null) {
            stopResizeFor(active);
        }
        sync();
        if (active !== null) {
            cameraToItem(active);
        }
        return true;
    }

    // ---------------------------------------------------------------------------------------------
    // Consume and expel, groups
    // ---------------------------------------------------------------------------------------------
    //
    // On the grid, a column of windows is a stack: windows on top of each other in the same
    // columns of cells. Consuming splits rows, expelling gives them back, and groups are
    // single items with several windows.

    /**
     * Puts `item` in the column of cells of `into`, which keeps the top half of its rows, giving
     * `item` the bottom half, like consuming a window into a column in niri.
     */
    function consume(item, into) {
        // Fullscreen and maximized windows keep their place until they're back to normal.
        if (item === into || modeOf(item) !== "normal" || modeOf(into) !== "normal") {
            return false;
        }

        if (grid.area(into).rows < 2) {
            return false;
        }

        // Take the window out first so that its cells don't get in the way. Gravity can move the
        // target then, so look it up again after every change.
        grid.remove(item);
        let target = grid.area(into);
        const top = Math.floor((target.rows + 1) / 2);
        const bottom = target.rows - top;
        grid.setArea(into, target.with({ rows: top }), Up);

        target = grid.area(into);
        grid.insert(item, new Area(target.col, target.bottom, target.cols, bottom));
        return true;
    }

    /**
     * Takes `item` out of its stack, full height beside it towards `dir`, and gives its rows to
     * the window it was split from, like expelling a window from a column in niri.
     */
    function expel(item, dir) {
        if (modeOf(item) !== "normal") {
            return false;
        }
        const area = grid.area(item);

        // The window right above or below in exactly the same columns, if any, gets the rows
        // back.
        const vertical = [Up, Down]
            .map((d) => grid.adjacent(item, d, null))
            .filter((k) => k !== null);
        const partner =
            vertical.find((k) => {
                const other = grid.area(k);
                return other.col === area.col && other.cols === area.cols;
            }) ?? null;
        if (vertical.length === 0) {
            // Not stacked with anything.
            return false;
        }

        grid.remove(item);
        if (partner !== null) {
            const other = grid.area(partner);
            const row = Math.min(other.row, area.row);
            const bottom = Math.max(other.bottom, area.bottom);
            grid.setArea(partner, other.with({ row, rows: bottom - row }), Right);
        }

        // Go past everything sharing columns with where the window was, or before all of it.
        const stack = grid.items.filter(({ area: b }) => b.col < area.right && area.col < b.right);
        let col;
        if (dir === Left) {
            col = stack.length > 0 ? Math.min(...stack.map(({ area: b }) => b.col)) : area.col;
        } else {
            col = stack.length > 0 ? Math.max(...stack.map(({ area: b }) => b.right)) : area.right;
        }
        grid.insert(item, new Area(col, 0, area.cols, grid.rows));
        return true;
    }

    /**
     * Takes the window at `idx` out of the group `item`, putting it beside the area towards `dir`
     * at the same size, and focusing it if it was focused.
     */
    function expelMember(item, idx, dir) {
        if (modeOf(item) !== "normal") {
            return false;
        }
        const area = grid.area(item);
        const wasActive = item === active && idx === item.active;
        const [win] = item.windows.splice(idx, 1);
        if (idx < item.active || item.active === item.windows.length) {
            item.active -= 1;
        }

        const added = putItem(win, item, area.with({ col: dir === Left ? area.col : area.right }));
        if (wasActive) {
            active = added;
        }
        return true;
    }

    /**
     * Splits the windows of the group `item` into a stack sharing its rows. Windows without a row
     * go after it.
     */
    function splitGroup(item) {
        const area = grid.area(item);
        const count = item.windows.length;
        const activeIdx = item.active;

        const rest = item.windows.splice(1);
        item.active = 0;

        // Split the rows as evenly as possible, giving the remainder to the top ones.
        const stacked = Math.min(count, area.rows);
        const base = Math.floor(area.rows / stacked);
        const extra = area.rows % stacked;
        const rowsOf = (i) => base + (i < extra ? 1 : 0);

        let row = area.row;
        const slices = [];
        for (let i = 0; i < count; i++) {
            if (i < stacked) {
                slices.push(area.with({ row, rows: rowsOf(i) }));
                row += rowsOf(i);
            } else {
                slices.push(area.with({ col: area.right }));
            }
        }

        grid.setArea(item, slices[0], Down);
        let focused = item;
        rest.forEach((win, i) => {
            const added = putItem(win, item, slices[i + 1]);
            if (i + 1 === activeIdx) {
                focused = added;
            }
        });
        active = focused;
        return true;
    }

    // ---------------------------------------------------------------------------------------------
    // Sizes
    // ---------------------------------------------------------------------------------------------

    /** Resizes an item to a new grid span, pushing others aside. */
    function resizeItem(item, cols, rows) {
        // Fullscreen and maximized windows take their size from the view until they're back.
        if (item === null || modeOf(item) !== "normal") {
            return false;
        }
        // The height changes first, then the width. A window on the bottom of the grid stays
        // there, and its top edge moves. Otherwise the bottom edge moves, and a window that
        // reaches the bottom grows up for the rest. The windows stuck to the edge that moves go
        // along with it.
        const area = grid.area(item);
        let changed = false;
        if (rows !== null && rows !== area.rows) {
            if (!onBottom(grid, area)) {
                const down = Math.min(rows, grid.rows - area.row);
                changed = stickyResize(grid, item, area.with({ rows: down }), Down) || changed;
            }
            const at = grid.area(item);
            if (rows !== at.rows && at.bottom === grid.rows) {
                const up = at.with({ row: Math.max(at.bottom - rows, 0), rows: Math.min(rows, at.bottom) });
                changed = stickyResize(grid, item, up, Up) || changed;
            }
        }
        const cur = grid.area(item);
        if (cols !== null && cols !== cur.cols) {
            changed = grid.resize(item, cols, cur.rows) || changed;
        }
        if (!changed) {
            return false;
        }
        sync();

        // Make sure the resized window stays in view.
        if (item === active) {
            cameraToItem(active);
        }
        return true;
    }

    /**
     * Whether `area` on grid `g` touches the bottom of the grid, which keeps its bottom edge
     * there. A window as tall as the grid isn't held there: it resizes from the bottom edge like
     * the windows that touch the top.
     */
    function onBottom(g, area) {
        return area.bottom === g.rows && area.row > 0;
    }

    /**
     * Gives `item` on grid `g` the new `area`, which moves its bottom edge (`dir` down) or its
     * top edge (`dir` up), and moves the windows stuck to that edge along with it: the ones right
     * across it whose whole facing edge lies along it. Growing takes rows from them and shrinking
     * gives rows to them, and the edge stops where one of them can't shrink any further. Other
     * windows in the way get pushed in `dir`, like with `Grid.setArea`.
     */
    function stickyResize(g, item, area, dir) {
        const orig = g.area(item);
        const stuck =
            area.row >= 0 && area.bottom <= g.rows
                ? g.items.filter(
                      ({ key, area: b }) =>
                          key !== item &&
                          modeOf(key) === "normal" &&
                          b.col >= orig.col &&
                          b.right <= orig.right &&
                          (dir === Down ? b.row === orig.bottom : b.bottom === orig.row),
                  )
                : [];
        if (stuck.length === 0) {
            return g.setArea(item, area, dir);
        }

        // Rows that the edge moves by, positive when the window grows.
        let delta = dir === Down ? area.bottom - orig.bottom : orig.row - area.row;
        if (delta > 0) {
            delta = Math.min(delta, ...stuck.map(({ key, area: b }) => b.rows - minRows(key)));
            if (delta <= 0) {
                return false;
            }
        }
        const resized =
            dir === Down
                ? orig.with({ rows: orig.rows + delta })
                : orig.with({ row: orig.row - delta, rows: orig.rows + delta });
        const moved = stuck.map(({ key, area: b }) => [
            key,
            dir === Down
                ? b.with({ row: b.row + delta, rows: b.rows - delta })
                : b.with({ rows: b.rows - delta }),
        ]);
        return g.place([[item, resized], ...moved], dir);
    }

    /** Fewest rows the windows of `item` fit in, from the height they need. */
    function minRows(item) {
        const height = Math.max(0, ...item.windows.map((win) => neededSize(win).h));
        return Math.min(cellsFor(height, metrics.cellH, metrics.gap), metrics.rows);
    }

    function isSizeChange(change) {
        return (
            change !== null &&
            typeof change === "object" &&
            (change.op === "set" || change.op === "adjust") &&
            (change.unit === "px" || change.unit === "%") &&
            Number.isFinite(change.value)
        );
    }

    function setWidth(target, change) {
        const item = itemFor(target);
        if (item === null || !isSizeChange(change)) {
            return false;
        }
        const m = metrics;
        const cols = grid.area(item).cols;

        let n;
        if (change.op === "set" && change.unit === "px") {
            // Like in niri, a fixed width is for the window, not counting its border.
            n = colsForWidth({ fixed: change.value + item.windows[0].borders.w });
        } else if (change.op === "set") {
            n = m.colsForProportion(change.value / 100);
        } else if (change.unit === "px") {
            n = cols + cellsForDelta(change.value, m.cellW + m.gap);
        } else {
            n = cols + cellsForDelta((change.value / 100) * m.colsPerView, 1);
        }
        return resizeItem(item, Math.max(n, 1), null);
    }

    function setHeight(target, change) {
        const item = itemFor(target);
        if (item === null || !isSizeChange(change)) {
            return false;
        }
        const m = metrics;
        const rows = grid.area(item).rows;

        let n;
        if (change.op === "set" && change.unit === "px") {
            // Like in niri, a fixed height is for the window, not counting its border.
            n = rowsForHeight(change.value + item.windows[0].borders.h);
        } else if (change.op === "set") {
            n = m.rowsForProportion(change.value / 100);
        } else if (change.unit === "px") {
            n = rows + cellsForDelta(change.value, m.cellH + m.gap);
        } else {
            n = rows + cellsForDelta((change.value / 100) * m.rows, 1);
        }
        return resizeItem(item, null, clamp(n, 1, m.rows));
    }

    function switchPresetWidth(target, forwards) {
        const item = itemFor(target);
        if (item === null) {
            return false;
        }
        const borders = item.windows[0].borders.w;
        const spans = setting("preset-widths").map((preset) => colsForPreset(preset, borders));
        return resizeItem(item, nextPresetSpan(grid.area(item).cols, spans, forwards), null);
    }

    function switchPresetHeight(target, forwards) {
        const item = itemFor(target);
        if (item === null) {
            return false;
        }
        const borders = item.windows[0].borders.h;
        const spans = setting("preset-heights").map((preset) => rowsForPreset(preset, borders));
        return resizeItem(item, null, nextPresetSpan(grid.area(item).rows, spans, forwards));
    }

    /** Toggles an item, by default the focused one, between the full view width and its own. */
    function toggleFullWidth(item = active) {
        if (item === null || modeOf(item) !== "normal") {
            return false;
        }

        // The window keeps its own width while full-width, so it comes back to it.
        item.fullWidth = !item.fullWidth;
        resizeItem(item, spanFor(item)[0], null);
        return true;
    }

    /** Toggles an item between as tall as the grid and the height it had before. */
    function toggleFullHeight(item) {
        if (item === null || modeOf(item) !== "normal") {
            return false;
        }
        const rows = grid.area(item).rows;
        if (rows < metrics.rows) {
            item.restoreRows = rows;
            return resizeItem(item, null, metrics.rows);
        }
        const back = item.restoreRows ?? Math.ceil(metrics.rows / 2);
        item.restoreRows = null;
        return resizeItem(item, null, back);
    }

    /**
     * Grows the focused window into the empty cells beside it in its rows, right and left, up to
     * the next window or the edge of the view, without pushing anything.
     */
    function expandToAvailableWidth() {
        if (active === null || modeOf(active) !== "normal" || active.fullWidth) {
            return false;
        }
        const area = grid.area(active);

        // Columns of cells fully inside the working area, once the camera gets where it's going.
        const m = metrics;
        const step = m.cellW + m.gap;
        const viewLeft = ws.camera.x + workingArea.x;
        const viewRight = viewLeft + workingArea.w;
        const firstVisible = toInt(Math.ceil(viewLeft / step));
        const endVisible = toInt(Math.floor((viewRight - m.cellW) / step)) + 1;

        // Edges of the nearest windows on either side in the same rows.
        const others = grid.items.filter(
            ({ key, area: b }) => key !== active && b.row < area.bottom && area.row < b.bottom,
        );
        const rightLimit = Math.min(
            ...others.map(({ area: b }) => b.col).filter((col) => col >= area.right),
        );
        // With gravity, the grid starts at column 0. Without, it goes on to the left too.
        const lefts = others.map(({ area: b }) => b.right).filter((right) => right <= area.col);
        const leftLimit = lefts.length > 0 ? Math.max(...lefts) : grid.gravity ? 0 : -Infinity;

        const left = Math.min(area.col, Math.max(leftLimit, firstVisible));
        const right = Math.max(area.right, Math.min(rightLimit, endVisible));
        const expanded = area.with({ col: left, cols: right - left });
        if (expanded.equals(area)) {
            return false;
        }

        stopResizeFor(active);
        grid.setArea(active, expanded, Right);
        sync();
        cameraToItem(active);
        return true;
    }

    // ---------------------------------------------------------------------------------------------
    // Fullscreen and maximized windows
    // ---------------------------------------------------------------------------------------------

    function requestMode(win, mode, request) {
        const item = itemOf(win);
        if (item === null) {
            return;
        }
        let { fullscreen, maximized } = item;
        if (request?.fullscreen !== undefined) {
            // Leaving fullscreen goes back to maximized if the window was.
            fullscreen = request.fullscreen;
        } else if (request?.maximized !== undefined) {
            // A fullscreen window stays fullscreen, and leaving it goes back to maximized.
            maximized = request.maximized;
        } else {
            fullscreen = mode === "fullscreen";
            maximized = mode === "maximized" || (fullscreen && item.maximized);
        }
        changeMode(item, fullscreen, maximized);
    }

    /**
     * Makes an item fullscreen, maximized or normal. Fullscreen and maximized windows push the
     * windows beside them aside on the grid, and the camera goes back to where it was when they
     * stop.
     */
    function changeMode(item, fullscreen, maximized) {
        if (item.fullscreen === fullscreen && item.maximized === maximized) {
            return false;
        }
        stopResizeFor(item);

        const wasNormal = modeOf(item) === "normal";
        item.fullscreen = fullscreen;
        item.maximized = maximized;
        fitToMode(item);

        if (item !== active) {
            return true;
        }

        // When the focused window goes fullscreen, remember the camera to restore later.
        const isNormal = modeOf(item) === "normal";
        if (wasNormal && !isNormal) {
            restore = { item, offset: ws.camera.x - itemX(item) };
        }

        if (!wasNormal && isNormal && restore?.item === item) {
            moveCameraTo(itemX(item) + restore.offset);
        }
        if (isNormal) {
            restore = null;
        }

        cameraToItem(item);
        return true;
    }

    /**
     * Gives an item that is going fullscreen or maximized enough cells to cover its width, across
     * all rows, or gives it back its own size and row when it's going back to normal.
     */
    function fitToMode(item) {
        const area = grid.area(item);
        const [cols, rows] = spanInMode(item);

        let next;
        if (modeOf(item) === "normal") {
            const row = item.rowToRestore ?? area.row;
            item.rowToRestore = null;
            next = new Area(area.col, row, cols, rows);
        } else {
            item.rowToRestore ??= area.row;
            next = new Area(area.col, 0, cols, rows);
        }
        if (next.equals(area)) {
            return;
        }

        grid.setArea(item, next, Right);
        sync();
    }

    // ---------------------------------------------------------------------------------------------
    // The view
    // ---------------------------------------------------------------------------------------------

    function centerColumn() {
        if (active === null) {
            return false;
        }
        moveCameraTo(itemX(active) + centeredOffset(null, active));
        stopResizeFor(active);
        return true;
    }

    /** Centers the windows that are fully in view together, by their span on the grid. */
    function centerVisibleColumns() {
        if (active === null || isCentering()) {
            return false;
        }

        const viewX = ws.camera.x;
        const { x: workingX, w: workingW } = workingArea;
        const gap = ws.config.gaps;

        let span = null;
        let activeVisible = false;
        for (const item of items) {
            const x = itemX(item);
            const right = x + itemWidth(item);
            if (x < viewX + workingX + gap || viewX + workingX + workingW < right + gap) {
                // The window goes off-screen.
                continue;
            }
            activeVisible ||= item === active;
            span = span === null ? [x, right] : [Math.min(span[0], x), Math.max(span[1], right)];
        }

        if (!activeVisible) {
            // The focused window isn't fully in view, so there's nothing meaningful to do.
            return false;
        }

        stopResizeFor(active);
        const [left, right] = span;
        const free = workingW - (right - left);
        moveCameraTo(left - free / 2 - workingX);
        // Just in case.
        cameraToItem(active);
        return true;
    }

    // ---------------------------------------------------------------------------------------------
    // Split and swap
    // ---------------------------------------------------------------------------------------------
    //
    // These act on two windows. The first press picks the focused window, which gets
    // highlighted; you focus another window as usual and press again to finish.

    /**
     * Picks the focused window for `action`, or if one is picked already, runs `run` on it and
     * the focused window. Picking the same window again cancels.
     */
    function pick(action, run) {
        if (active === null) {
            return false;
        }
        if (picking === null || picking.action !== action) {
            picking = { action, first: active };
            return true;
        }

        const { first } = picking;
        picking = null;
        if (first === active) {
            // Cancelled.
            return true;
        }
        return changeGrid(() => run(first, active));
    }

    /**
     * Splits the cells of `first` in two, side by side if `horizontal`, or stacked, and moves
     * `second` into the half on its side. `first` keeps the larger half.
     */
    function split(first, second, horizontal) {
        if (modeOf(first) !== "normal" || modeOf(second) !== "normal") {
            return false;
        }

        // Which side of `first` the second window comes from, by their centers.
        const a = grid.area(first);
        const b = grid.area(second);
        const before = horizontal
            ? b.col * 2 + b.cols < a.col * 2 + a.cols
            : b.row * 2 + b.rows < a.row * 2 + a.rows;
        if ((horizontal ? a.cols : a.rows) < 2) {
            return false;
        }

        // Take the second window out first, so that its cells free up. Gravity can move the
        // first one then, so look it up again.
        grid.remove(second);
        const area = grid.area(first);
        const span = horizontal ? area.cols : area.rows;
        const half = Math.floor(span / 2);
        let kept;
        let given;
        if (horizontal) {
            kept = before
                ? area.with({ col: area.col + half, cols: span - half })
                : area.with({ cols: span - half });
            given = before ? area.with({ cols: half }) : area.with({ col: area.right - half, cols: half });
        } else {
            kept = before
                ? area.with({ row: area.row + half, rows: span - half })
                : area.with({ rows: span - half });
            given = before ? area.with({ rows: half }) : area.with({ row: area.bottom - half, rows: half });
        }
        grid.place([
            [first, kept],
            [second, given],
        ]);
        return true;
    }

    // ---------------------------------------------------------------------------------------------
    // Targets
    // ---------------------------------------------------------------------------------------------
    //
    // Stuffing and dragging show where a window can go as targets drawn on the windows: a pill on
    // each seam it can be stuffed into, a pill between two windows of a group it can join, and
    // while dragging, a dot near each edge of a window it can split. Pills sit on the windows'
    // edges and dots inside them, never only in the gaps, so that they work without gaps too.
    //
    // A target is `{ key, kind, at }`, with `at` its middle on the canvas, and for a pill,
    // `vertical` and `length`. What else it has depends on its kind:
    //
    // - `"seam"`: `seam`, to stuff the window into, see below.
    // - `"member"`: `item` and `index`, to join the group `item` at `index` in its windows.
    // - `"split"`: `item` and `dir`, to split `item`, taking the half of its cells towards `dir`.

    /**
     * Seams on `g` that `item` could go into, leaving out its own: `{ a, b, vertical }`, with `a`
     * left of or above `b`, and `vertical` for side by side.
     */
    function seamsOn(g, item) {
        const others = g.items.filter(({ key }) => key !== item && modeOf(key) === "normal");
        const seams = [];
        for (const { key: a, area: ra } of others) {
            for (const { key: b, area: rb } of others) {
                if (a === b) continue;
                const rows = Math.min(ra.bottom, rb.bottom) - Math.max(ra.row, rb.row);
                if (ra.right === rb.col && rows > 0 && ra.cols + rb.cols >= 3) {
                    seams.push({ a, b, vertical: true });
                }
                const cols = Math.min(ra.right, rb.right) - Math.max(ra.col, rb.col);
                if (ra.bottom === rb.row && cols > 0 && ra.rows + rb.rows >= 3) {
                    seams.push({ a, b, vertical: false });
                }
            }
        }
        return seams;
    }

    /** A pill target at `at`, as long as a part of `span`. */
    function pill(key, at, vertical, span, what) {
        const length = clamp(span * 0.3, Math.min(TARGET_PILL_MIN, span), TARGET_PILL_MAX);
        return { key, at, vertical, length, ...what };
    }

    /** The pill for stuffing into `seam` on `g`: on the middle of the edge the two windows share. */
    function seamTarget(g, seam) {
        const ra = areaRect(g.area(seam.a));
        const rb = areaRect(g.area(seam.b));
        const key = `seam:${seam.a.key}:${seam.b.key}:${seam.vertical ? "v" : "h"}`;
        if (seam.vertical) {
            const top = Math.max(ra.y, rb.y);
            const bottom = Math.min(ra.y + ra.h, rb.y + rb.h);
            const at = { x: (ra.x + ra.w + rb.x) / 2, y: (top + bottom) / 2 };
            return pill(key, at, true, bottom - top, { kind: "seam", seam });
        }
        const left = Math.max(ra.x, rb.x);
        const right = Math.min(ra.x + ra.w, rb.x + rb.w);
        const at = { x: (left + right) / 2, y: (ra.y + ra.h + rb.y) / 2 };
        return pill(key, at, false, right - left, { kind: "seam", seam });
    }

    /** The pills for joining the group `item`, between each two of its windows. */
    function memberTargets(item) {
        if (item.windows.length < 2 || modeOf(item) !== "normal") {
            return [];
        }
        const area = windowRect(item);
        const places = carouselLayout(item, area);
        return places.slice(1).map(({ slot }, i) => {
            const before = places[i].slot;
            const at = { x: (before.x + before.w + slot.x) / 2, y: area.y + area.h / 2 };
            return pill(`member:${item.key}:${i + 1}`, at, true, area.h, {
                kind: "member",
                item,
                index: i + 1,
            });
        });
    }

    /**
     * The dots for splitting `item` on `g`, inside each edge it can split along. A group's are
     * around its active window, clear of the pills between its windows.
     */
    function splitTargets(g, item) {
        if (modeOf(item) !== "normal") {
            return [];
        }
        const area = g.area(item);
        const r =
            item.windows.length > 1
                ? carouselLayout(item, areaRect(area))[item.active].slot
                : areaRect(area);
        const ix = Math.min(TARGET_INSET, r.w / 4);
        const iy = Math.min(TARGET_INSET, r.h / 4);
        const cx = r.x + r.w / 2;
        const cy = r.y + r.h / 2;
        return [
            [Left, area.cols, { x: r.x + ix, y: cy }],
            [Right, area.cols, { x: r.x + r.w - ix, y: cy }],
            [Up, area.rows, { x: cx, y: r.y + iy }],
            [Down, area.rows, { x: cx, y: r.y + r.h - iy }],
        ]
            .filter(([, span]) => span >= 2)
            .map(([dir, , at]) => ({ key: `split:${item.key}:${dir}`, kind: "split", item, dir, at }));
    }

    /**
     * Targets in view for stuffing `item`: the seams it can go into, and if it's one window, the
     * groups it can join.
     */
    function stuffTargets(item) {
        const inView = ({ at }) => ws.camera.x <= at.x && at.x <= ws.camera.x + viewSize.w;
        const seams = seamsOn(grid, item).map((seam) => seamTarget(grid, seam));
        const members =
            item.windows.length === 1
                ? items.filter((other) => other !== item).flatMap(memberTargets)
                : [];
        return [...seams, ...members].filter(inView);
    }

    /**
     * Every target on `g` for a dragged window, by the windows they're for: `{ items, seams }`,
     * with `items` each window's rect and own targets, and `seams` the pills with the two windows
     * they're between. A drag works them out once, see `dragOver`.
     */
    function dragTargetsOn(g) {
        const items = g.items
            .filter(({ key }) => modeOf(key) === "normal")
            .map(({ key, area }) => ({
                key,
                rect: areaRect(area),
                targets: [...splitTargets(g, key), ...memberTargets(key)],
            }));
        const seams = seamsOn(g, null).map((seam) => ({ ...seam, target: seamTarget(g, seam) }));
        return { items, seams };
    }

    /**
     * The targets among `all` for a window dragged with the pointer at `pointer`: those of the
     * windows under it or close by, and the seams around them.
     */
    function targetsNear(all, pointer) {
        const reach = TARGET_REACH;
        const near = all.items.filter(
            ({ rect: r }) =>
                r.x - reach <= pointer.x &&
                pointer.x < r.x + r.w + reach &&
                r.y - reach <= pointer.y &&
                pointer.y < r.y + r.h + reach,
        );
        const keys = new Set(near.map(({ key }) => key));
        return [
            ...near.flatMap(({ targets }) => targets),
            ...all.seams.filter(({ a, b }) => keys.has(a) || keys.has(b)).map(({ target }) => target),
        ];
    }

    /** How far `point` is from `target`: from a dot's middle, or from a pill's line. */
    function distanceTo(target, point) {
        const dx = point.x - target.at.x;
        const dy = point.y - target.at.y;
        if (target.kind === "split") {
            return Math.hypot(dx, dy);
        }
        const along = Math.max(0, Math.abs(target.vertical ? dy : dx) - target.length / 2);
        return Math.hypot(along, target.vertical ? dx : dy);
    }

    /** The target within reach of `point`, the nearest if several are, or `null`. */
    function targetAt(targets, point) {
        const reached = targets.filter((target) => distanceTo(target, point) < TARGET_REACH);
        return minBy(reached, (target) => [distanceTo(target, point)]);
    }

    /** The target nearest to `point`, however far, or `null`. */
    function nearestTarget(targets, point) {
        return minBy(targets, ({ at }) => [Math.hypot(at.x - point.x, at.y - point.y)]);
    }

    /** Where a target is drawn, larger when it's the one picked or under the pointer. */
    function targetRect(target, current) {
        let w;
        let h;
        if (target.kind === "split") {
            w = h = current ? TARGET_DOT_ACTIVE : TARGET_DOT;
        } else {
            const thickness = current ? TARGET_PILL_ACTIVE : TARGET_PILL;
            [w, h] = target.vertical ? [thickness, target.length] : [target.length, thickness];
        }
        return { x: pixel(target.at.x - w / 2), y: pixel(target.at.y - h / 2), w, h };
    }

    /** Draws `targets`, with `current` stood out, and takes away the ones drawn before. */
    function drawTargets(targets, current) {
        const color = opaque(setting("hint-color"));
        const keys = new Set();
        for (const target of targets) {
            keys.add(target.key);
            let node = targetNodes.get(target.key);
            if (node === undefined) {
                node = bento.createNode("box", {
                    transitions: {
                        rect: TARGET_MOTION,
                        opacity: TARGET_MOTION,
                        cornerRadius: TARGET_MOTION,
                    },
                    enter: { opacity: 0 },
                });
                targetNodes.set(target.key, node);
                targetLayer.append(node);
            }
            const on = target.key === current?.key;
            const rect = targetRect(target, on);
            node.set({
                rect,
                cornerRadius: Math.min(rect.w, rect.h) / 2,
                background: color,
                // So that it shows on windows of its own color.
                border: { width: 1, color: TARGET_OUTLINE },
                opacity: on ? 1 : TARGET_IDLE_OPACITY,
            });
        }
        for (const [key, node] of targetNodes) {
            if (!keys.has(key)) {
                node.remove();
                targetNodes.delete(key);
            }
        }
        raiseOverlay();
    }

    // ---------------------------------------------------------------------------------------------
    // Stuffing a window between two others
    // ---------------------------------------------------------------------------------------------
    //
    // A seam is where two windows touch, side by side or stacked. Stuffing a window into a seam
    // splits the span of the two windows in three: they keep their outer edges and shrink towards
    // each other, and the window takes the middle third, along the part of the seam they share.
    // A window can also be stuffed between two windows of a group, which it joins.

    /**
     * New areas for stuffing `item` into `seam` on `g`, with `item` already out of it: pairs for
     * `Grid.place`, or `null` if the seam isn't there anymore or is too small.
     */
    function stuffPlan(g, item, seam) {
        const ra = g.area(seam.a);
        const rb = g.area(seam.b);
        if (ra === null || rb === null) return null;

        const [t1, t2, t3] = thirds(seam.vertical ? ra.cols + rb.cols : ra.rows + rb.rows);
        if (seam.vertical) {
            const top = Math.max(ra.row, rb.row);
            const bottom = Math.min(ra.bottom, rb.bottom);
            if (ra.right !== rb.col || top >= bottom || t3 < 1) return null;
            return [
                [seam.a, ra.with({ cols: t1 })],
                [item, new Area(ra.col + t1, top, t2, bottom - top)],
                [seam.b, rb.with({ col: ra.col + t1 + t2, cols: t3 })],
            ];
        }
        const left = Math.max(ra.col, rb.col);
        const right = Math.min(ra.right, rb.right);
        if (ra.bottom !== rb.row || left >= right || t3 < 1) return null;
        return [
            [seam.a, ra.with({ rows: t1 })],
            [item, new Area(left, ra.row + t1, right - left, t2)],
            [seam.b, rb.with({ row: ra.row + t1 + t2, rows: t3 })],
        ];
    }

    /** Middle of an item on the canvas. */
    function middleOf(item) {
        const r = itemRect(item);
        return { x: r.x + r.w / 2, y: r.y + r.h / 2 };
    }

    /** Keeps the target picked for `stuff` where it is as windows change, or cancels. */
    function checkTarget() {
        const targets = stuffTargets(picking.first);
        const target =
            targets.find(({ key }) => key === picking.target.key) ??
            nearestTarget(targets, middleOf(picking.first));
        picking = target === null ? null : { ...picking, target };
    }

    /** Moves the target picked for `stuff` to the nearest one in `dir`. */
    function moveTarget(dir) {
        const from = picking.target.at;
        const ahead = stuffTargets(picking.first).filter(({ at }) => {
            return { [Left]: at.x < from.x, [Right]: at.x > from.x, [Up]: at.y < from.y, [Down]: at.y > from.y }[dir];
        });
        // Prefer targets straight ahead over ones off to the side.
        const best = minBy(ahead, ({ at }) => {
            const along = isHorizontal(dir) ? Math.abs(at.x - from.x) : Math.abs(at.y - from.y);
            const across = isHorizontal(dir) ? Math.abs(at.y - from.y) : Math.abs(at.x - from.x);
            return [along + across * 2];
        });
        if (best !== null) {
            picking = { ...picking, target: best };
        }
    }

    /**
     * Starts picking a target for the focused window, starting with the nearest one, or puts the
     * window there.
     */
    function stuff() {
        if (picking?.action === "stuff") {
            const { first, target } = picking;
            picking = null;
            return stuffInto(first, target);
        }

        if (active === null || modeOf(active) !== "normal") {
            return false;
        }
        const target = nearestTarget(stuffTargets(active), middleOf(active));
        if (target === null) {
            return false;
        }
        picking = { action: "stuff", first: active, target };
        return true;
    }

    /** Puts `item` where `target` says: into a seam, or into a group. */
    function stuffInto(item, target) {
        if (target.kind === "member") {
            const { item: into, index } = target;
            if (!items.includes(into) || index > into.windows.length) return false;
            return changeGrid(() => {
                const wasActive = active === item;
                takeItem(item);
                into.windows.splice(index, 0, ...item.windows);
                if (wasActive) {
                    into.active = index;
                    active = into;
                } else if (index <= into.active) {
                    into.active += item.windows.length;
                }
                return true;
            });
        }
        const g = grid.clone();
        g.remove(item);
        const plan = stuffPlan(g, item, target.seam);
        return (
            plan !== null &&
            changeGrid(() => {
                grid.remove(item);
                grid.place(plan);
                return true;
            })
        );
    }

    /** Swaps the cells of two windows, so that each takes the other's place and size. */
    function swap(first, second) {
        if (modeOf(first) !== "normal" || modeOf(second) !== "normal") {
            return false;
        }
        const a = grid.area(first);
        const b = grid.area(second);
        grid.place([
            [first, b],
            [second, a],
        ]);
        return true;
    }

    /**
     * Snaps the camera after a swipe to the window edges nearest to where it would coast, and
     * focuses the furthest window in view in the direction of the swipe, preferring the row focus
     * was in.
     */
    function gestureEnd(velocity, projected) {
        if (items.length === 0) {
            return;
        }
        // Snap for where the camera would coast to after the swipe.
        const current = ws.camera.x;
        const target = projected?.x ?? current;
        const gaps = ws.config.gaps;

        // Snapping points: camera positions where the view lines up with window edges on either
        // side, with the window to focus for each.
        const snaps = [];
        if (isCentering()) {
            for (const item of items) {
                const x = itemX(item);
                const w = itemWidth(item);
                const mode = modeOf(item);
                const area = mode === "maximized" ? parentArea : workingArea;
                let pos;
                if (mode === "fullscreen") {
                    pos = x;
                } else if (area.w <= w) {
                    pos = x - area.x;
                } else {
                    pos = x - (area.w - w) / 2 - area.x;
                }
                snaps.push({ pos, item });
            }
        } else {
            const onOverflow = setting("center-focused-window") === "on-overflow";

            // Width of the window next to `item` in `dir` on the grid, if any.
            const adjacentWidth = (item, dir) => {
                const other = grid.adjacent(item, dir, null);
                return other === null ? null : itemWidth(other);
            };

            const edgesOf = (item) => {
                const x = itemX(item);
                const w = itemWidth(item);
                const mode = modeOf(item);

                // Normal windows align with the working area, but fullscreen ones with the view.
                if (mode === "fullscreen") {
                    return [x, x + w - viewSize.w];
                }

                const area = mode === "maximized" ? parentArea : workingArea;
                const leftStrut = area.x;
                const rightStrut = viewSize.w - area.w - area.x;
                // Logic from computeNewViewOffset.
                const padding = mode === "maximized" ? 0 : clamp((area.w - w) / 2, 0, gaps);
                const center = area.w <= w ? x - leftStrut : x - (area.w - w) / 2 - leftStrut;
                const isOverflowing = (adjacentW) =>
                    onOverflow && adjacentW !== null && adjacentW + 3 * gaps + w > area.w;

                const left = isOverflowing(adjacentWidth(item, Right))
                    ? center
                    : x - padding - leftStrut;
                const right = isOverflowing(adjacentWidth(item, Left))
                    ? center + viewSize.w
                    : x + w + padding + rightStrut;
                return [left, right - viewSize.w];
            };
            const edges = items.map((item) => [item, edgesOf(item)]);

            // Don't snap further than the leftmost or rightmost window, as that's generally not
            // wanted. It's fine if the leftmost snap is right of the rightmost one: that happens
            // when the windows span less than the view.
            const leftmost = minBy(edges, ([, [left]]) => [left]);
            const rightmost = maxBy(edges, ([, [, right]]) => [right]);
            const leftmostSnap = leftmost[1][0];
            const rightmostSnap = rightmost[1][1];
            snaps.push({ pos: leftmostSnap, item: leftmost[0] });
            snaps.push({ pos: rightmostSnap, item: rightmost[0] });

            for (const [item, [left, right]] of edges) {
                for (const pos of [left, right]) {
                    if (leftmostSnap < pos && pos < rightmostSnap) {
                        snaps.push({ pos, item });
                    }
                }
            }
        }

        const snap = minBy(snaps, (s) => [Math.abs(s.pos - target)]);
        let next = snap.item;

        if (!isCentering()) {
            // Focus the furthest window towards the direction of the swipe that is fully in view
            // after snapping, preferring the row focus was in.
            const isVisible = (item) => {
                const x = itemX(item);
                const w = itemWidth(item);
                const mode = modeOf(item);
                if (mode === "fullscreen") {
                    return snap.pos <= x && x + w <= snap.pos + viewSize.w;
                }
                const area = mode === "maximized" ? parentArea : workingArea;
                const padding = mode === "maximized" ? 0 : clamp((area.w - w) / 2, 0, gaps);
                return (
                    snap.pos + area.x <= x - padding &&
                    x + w + padding <= snap.pos + area.x + area.w
                );
            };

            const row = focusLines()?.row ?? null;
            const inRow = (item) => {
                const area = grid.area(item);
                return row !== null && area.row <= row && row < area.bottom;
            };

            const forward = target >= current;
            const furthest = (inRowOnly) =>
                maxBy(
                    items.filter((item) => isVisible(item) && (!inRowOnly || inRow(item))),
                    (item) => {
                        const left = itemX(item);
                        const right = left + itemWidth(item);
                        return forward ? [right, left] : [-left, -right];
                    },
                );
            next = furthest(true) ?? furthest(false) ?? next;
        }

        if (active !== next) {
            restore = null;
            prevOnRemoval = null;
        }
        active = next;

        // bento animates from the speed of the swipe.
        moveCamera({ x: snap.pos });
        // Deal with things like snapping to the right edge of a window wider than the view.
        cameraToItem(next);
    }

    /**
     * Works out the grid again for the view or config, which can change the cells. Windows keep
     * their order, and their sizes resolve to spans on the new cells, so proportional sizes stay
     * proportional.
     */
    function reconfigure() {
        const activeX = active === null ? null : itemX(active);
        const prevColsPerView = metrics.colsPerView;
        updateGeometry();
        rescale(prevColsPerView);

        let animate = false;
        if (grid.gravity !== gravityOption()) {
            grid.setGravity(gravityOption());
            sync();
            animate = true;
        } else {
            sync();
            // Cell size changes move every window, so keep the view on the focused one.
            if (activeX !== null && itemX(active) !== activeX) {
                moveCamera({ x: ws.camera.x + itemX(active) - activeX }, { animate: false });
            }
        }

        // Apply always-center and such right away.
        if (active !== null) {
            cameraToItem(active);
        }
        flush(animate);
    }

    /** Resizes every item to its span on the current cells, if that changed anything. */
    function rescale(prevColsPerView) {
        const rowsChanged = grid.rows !== metrics.rows;
        if (rowsChanged) {
            forgetRows(metrics.rows / grid.rows);
        }
        const spans = new Map(items.map((item) => [item, spanInMode(item)]));
        const resized = items.some((item) => {
            const area = grid.area(item);
            const [cols, rows] = spans.get(item);
            return area.cols !== cols || area.rows !== rows;
        });
        if (resized || metrics.colsPerView !== prevColsPerView || grid.rows !== metrics.rows) {
            grid.rescale(
                metrics.colsPerView / prevColsPerView,
                (item) => spans.get(item),
                metrics.rows,
            );
        }
        if (rowsChanged) {
            for (const item of items) {
                const rows = grid.area(item).rows;
                if (modeOf(item) === "normal" && rows !== spanFor(item)[1]) {
                    item.fittedRows = rows;
                }
            }
        }
    }

    /**
     * Lets go of what's kept in rows of the old grid, for a grid with `ratio` times as many rows:
     * rows to come back to scale, and a pointer resize, which started on the old rows, ends.
     */
    function forgetRows(ratio) {
        resize = null;
        grid.setPinned(null);
        anchor = null;
        for (const item of items) {
            item.fittedRows = null;
            if (item.rowToRestore !== null) {
                item.rowToRestore = clamp(round(item.rowToRestore * ratio), 0, metrics.rows - 1);
            }
            if (item.restoreRows !== null) {
                item.restoreRows = clamp(round(item.restoreRows * ratio), 1, metrics.rows);
            }
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Pointer resizing
    // ---------------------------------------------------------------------------------------------
    //
    // The size snaps to cells and neighbours get pushed aside as the pointer moves, always
    // starting over from the grid as it was when the resize started, so windows pushed aside come
    // back when the resize shrinks again. The window being resized is pinned: gravity leaves it
    // where it is until the resize ends.

    function resizeBegin(win, r) {
        if (resize !== null) {
            return false;
        }
        const item = itemOf(win);
        if (item === null || modeOf(item) !== "normal") {
            return false;
        }

        grid.setPinned(item);
        resize = { win, item, edges: r.edges, original: grid.clone() };
        return true;
    }

    function resizeUpdate(win, r) {
        if (resize === null || resize.win.id !== win.id) {
            return;
        }
        resizeOnGrid(r.delta);
    }

    function resizeEnd(win) {
        if (resize === null || resize.win.id !== win.id) {
            return;
        }
        // Scroll to the window right away.
        if (resize.item === active) {
            cameraToItem(active);
        }
        stopResize();
    }

    /** Ends the ongoing resize, if any, and lets the window held by the pointer fall into place. */
    function stopResize() {
        resize = null;
        if (grid.pinned !== null) {
            grid.setPinned(null);
            sync();
        }
    }

    function stopResizeFor(item) {
        if (resize !== null && resize.item === item) {
            stopResize();
        }
    }

    /** Resizes by the pointer moving `delta` since the start, snapping to cells. */
    function resizeOnGrid(delta) {
        const { item, edges, original } = resize;

        // Windows opened or closed during the resize make the snapshot stale, so stop there.
        if (original.length !== items.length || !items.every((it) => original.area(it) !== null)) {
            stopResize();
            return;
        }
        const orig = original.area(item);

        const m = metrics;
        const dx = round(delta.x / (m.cellW + m.gap));
        const dy = round(delta.y / (m.cellH + m.gap));

        let next = original.clone();
        if (edges.top || edges.bottom) {
            if (edges.top) {
                const row = clamp(orig.row + dy, 0, orig.bottom - 1);
                stickyResize(next, item, orig.with({ row, rows: orig.bottom - row }), Up);
            } else if (!onBottom(original, orig)) {
                // A window on the bottom of the grid stays there, so its bottom edge doesn't move.
                const rows = clamp(orig.rows + dy, 1, m.rows - orig.row);
                stickyResize(next, item, orig.with({ rows }), Down);
            }
        }
        if (edges.left || edges.right) {
            const cur = next.area(item);
            if (edges.left) {
                // Grow left only as far as the windows to the left can go before the left edge
                // of the grid. The opposite edge stays still.
                let by = Math.min(dx, orig.cols - 1);
                for (;;) {
                    const attempt = next.clone();
                    const area = cur.with({ col: cur.col + by, cols: orig.cols - by });
                    if (attempt.setArea(item, area, Left) || by >= 0) {
                        next = attempt;
                        break;
                    }
                    by += 1;
                }
            } else {
                const cols = Math.max(orig.cols + dx, 1);
                next.setArea(item, cur.with({ cols }), Right);
            }
        }

        if (next.equals(grid)) {
            return;
        }
        grid = next;
        sync();
    }

    // ---------------------------------------------------------------------------------------------
    // Dragging and dropping windows
    // ---------------------------------------------------------------------------------------------

    /**
     * Where a window dragged to `rect` with the pointer at `pointer` drops on grid `g`, when it
     * isn't on a target for a seam or a group, as `{ area, split }`.
     *
     * On the dot near an edge of another window, it splits that window: the dropped window takes
     * the half of its cells on that side, and `split` is `[item, area]` with the other half.
     * Otherwise the window goes to the cells nearest to its top-left corner, at its size, and
     * `area` is where it lands after pushing and gravity.
     */
    function dropPlan(g, pointer, rect) {
        const target = dropTargetAt(g, pointer);
        if (target?.kind === "split") {
            const [dropped, kept] = splitAreas(g.area(target.item), target.dir);
            return { area: dropped, split: [target.item, kept] };
        }
        return { area: landingOn(g, freeArea(rect)), split: null };
    }

    /** The cells nearest to a window dropped at `rect` away from targets, at its size. */
    function freeArea(rect) {
        const m = metrics;
        const cols = clamp(round((rect.w + m.gap) / (m.cellW + m.gap)), 1, MAX_COLS);
        const rows = clamp(round((rect.h + m.gap) / (m.cellH + m.gap)), 1, m.rows);
        return areaAt(rect.x, rect.y, cols, rows);
    }

    /** Where a window put at `area` on `g` lands, after pushing and gravity. */
    function landingOn(g, area) {
        const preview = g.clone();
        const probe = {};
        preview.insert(probe, area);
        return preview.area(probe);
    }

    /** The target that a window dragged with the pointer at `pointer` is on, on `g`, or `null`. */
    function dropTargetAt(g, pointer) {
        return pointer ? targetAt(targetsNear(dragTargetsOn(g), pointer), pointer) : null;
    }

    /**
     * Areas that a window dropped to split `a` in `dir` and the window at `a` get. The dropped
     * window takes the half on the side in `dir`, rounding down.
     */
    function splitAreas(a, dir) {
        const halfCols = Math.floor(a.cols / 2);
        const halfRows = Math.floor(a.rows / 2);
        switch (dir) {
            case Left:
                return [
                    new Area(a.col, a.row, halfCols, a.rows),
                    new Area(a.col + halfCols, a.row, a.cols - halfCols, a.rows),
                ];
            case Right:
                return [
                    new Area(a.right - halfCols, a.row, halfCols, a.rows),
                    new Area(a.col, a.row, a.cols - halfCols, a.rows),
                ];
            case Up:
                return [
                    new Area(a.col, a.row, a.cols, halfRows),
                    new Area(a.col, a.row + halfRows, a.cols, a.rows - halfRows),
                ];
            case Down:
                return [
                    new Area(a.col, a.bottom - halfRows, a.cols, halfRows),
                    new Area(a.col, a.row, a.cols, a.rows - halfRows),
                ];
        }
    }

    /** The grid without `win`, which is being dragged, in case it's still in the layout. */
    function gridWithout(win) {
        const g = grid.clone();
        const own = itemOf(win);
        if (own !== null) {
            g.remove(own);
        }
        return g;
    }

    /**
     * Shows where a window dragged to `rect` with the pointer at `pointer` can go: the targets
     * around the pointer, the one it's on stood out, and when it's on none, the cells it lands on.
     *
     * A drag moves often, so what doesn't depend on the pointer is worked out once and kept in
     * `dragging` until the layout changes, see `flush`: the grid without the dragged window, its
     * targets, and the cells a window lands on from each place it can be put.
     */
    function dragOver(win, pointer, rect) {
        if (dragging?.win !== win.id || dragging.all === null) {
            const g = gridWithout(win);
            dragging = { win: win.id, g, all: dragTargetsOn(g), landings: new Map() };
        }
        const targets = pointer ? targetsNear(dragging.all, pointer) : [];
        const current = pointer ? targetAt(targets, pointer) : null;
        dragging.targets = targets;
        dragging.current = current;
        drawTargets(targets, current);
        showHint("drop", current === null ? landing(rect) : null);
    }

    function dragLeave() {
        dragging = null;
        drawTargets([], null);
        showHint("drop", null);
    }

    /** The cells a window dragged to `rect` away from targets would land on, to highlight them. */
    function landing(rect) {
        const { g, landings } = dragging;
        const area = freeArea(rect);
        const key = `${area.col},${area.row},${area.cols},${area.rows}`;
        let cells = landings.get(key);
        if (cells === undefined) {
            cells = areaRect(landingOn(g, area));
            landings.set(key, cells);
        }
        if (g.length > 0) {
            return cells;
        }

        // The first window on an empty workspace moves the camera, see `addWindow`. Show the
        // highlight where the window will be on screen then.
        const fit = isCentering() ? computeCentered : computeFit;
        const camera = cells.x + fit(cells.x, cells.x, cells.w, "normal");
        return { ...cells, x: cells.x - camera + ws.camera.x };
    }

    /**
     * Holds `win` in its place while a drag hasn't pulled it loose, drawn `offset` away from it,
     * or lets it go back there with `null`.
     */
    function hold(win, offset) {
        held = offset === null || itemOf(win) === null ? null : { win, offset };
    }

    /**
     * Takes `win` off the grid and out of its group as it comes loose in a drag, normal sized.
     * Returns what the drag needs, or `null` if it isn't on the grid: `rect`, where it goes on
     * the grid at that size, `intent`, its size to keep, and `back`, where it came from, for
     * `putBack`.
     */
    function lift(win) {
        const item = itemOf(win);
        if (item === null) {
            return null;
        }
        // It leaves fullscreen and maximized first, to take its own cells again.
        changeMode(item, false, false);
        const index = item.windows.indexOf(win);
        const area = grid.area(item);
        const cells = areaRect(area);
        const rect = item.windows.length > 1 ? carouselLayout(item, cells)[index].rect : cells;
        const intent = { ...intentOf(item), maximized: false };
        const back = { area, group: item.windows.length > 1 ? item : null, index };

        held = null;
        if (peeked === win.id) {
            peeked = null;
        }
        if (resize?.win.id === win.id) {
            stopResize();
        }
        unclip(win);
        win.group?.remove(win);
        win.setMode("normal");
        if (item.windows.length > 1) {
            removeMember(item, win);
        } else {
            removeItem(item);
        }
        return { rect, intent, back };
    }

    /**
     * Puts a window dropped at the end of a drag where `dragOver` showed, with the pointer at
     * `pointer` and the window at `rect`: into the group or the seam it's on, splitting the window
     * whose dot it's on, or into the cells nearest to it, after pushing and gravity. It keeps
     * `intent`, the size it had before it came loose, and takes focus.
     */
    function dropWindow(win, pointer, rect, intent) {
        const target = dropTargetAt(grid, pointer);
        if (target?.kind === "member") {
            joinGroup(win, target, true);
            return;
        }
        const item = makeItem([win], intent);
        const wasEmpty = items.length === 0;
        const stuffed = target?.kind === "seam" ? stuffPlan(grid, item, target.seam) : null;
        if (stuffed !== null) {
            grid.place(stuffed);
        } else {
            const plan = dropPlan(grid, pointer, rect);
            const areas = [[item, plan.area]];
            if (plan.split !== null) {
                areas.push(plan.split);
            }
            grid.place(areas);
        }
        items.push(item);
        finishAdd(item, wasEmpty, true);
    }

    /**
     * Puts a window whose drag was cancelled back where `lift` took it from, `back`: into its
     * group at its place, or at its cells, pushing the windows there. With `back` null, it goes
     * right of the focused window. It keeps `intent`, and takes focus.
     */
    function putBack(win, back, intent) {
        const group = back?.group ?? null;
        if (group !== null && items.includes(group) && modeOf(group) === "normal") {
            const index = Math.min(back.index, group.windows.length);
            joinGroup(win, { item: group, index }, true);
            return;
        }
        const item = makeItem([win], intent);
        const wasEmpty = items.length === 0;
        if (back === null) {
            const [cols, rows] = spanFor(item);
            grid.insertAfter(item, active, cols, rows);
        } else {
            grid.insert(item, back.area);
        }
        items.push(item);
        finishAdd(item, wasEmpty, true);
    }

    /**
     * Moves the camera `dx` along, for a window dragged near the view's edge, as far as some
     * window stays in view. Returns how far it moved.
     */
    function scrollBy(dx) {
        if (items.length === 0) {
            return 0;
        }
        const rects = items.map(itemRect);
        const min = Math.min(...rects.map((r) => r.x)) - parentArea.w;
        const max = Math.max(...rects.map((r) => r.x + r.w)) - parentArea.x;
        const from = ws.camera.x;
        // Only ever towards the edge, even from outside of the bounds.
        const to =
            dx < 0
                ? Math.min(from, Math.max(from + dx, min))
                : Math.max(from, Math.min(from + dx, max));
        if (to === from) {
            return 0;
        }
        ws.camera.move({ x: to }, { animate: false });
        return to - from;
    }

    // ---------------------------------------------------------------------------------------------
    // Moving between workspaces, reloading, switching engines
    // ---------------------------------------------------------------------------------------------

    /** Reads a size intent from saved data, or `null` if it doesn't make sense. */
    function readIntent(data) {
        const isPreset = (p) =>
            p !== null &&
            typeof p === "object" &&
            (Number.isFinite(p.proportion) || Number.isFinite(p.fixed));
        const isSpan = (s) =>
            s === null ||
            (typeof s === "object" &&
                ((Number.isInteger(s.cells) && Number.isInteger(s.of)) ||
                    isPreset(s.preset ?? null)));
        if (
            !data ||
            !isPreset(data.width ?? null) ||
            !isSpan(data.cols ?? null) ||
            !isSpan(data.rows ?? null)
        ) {
            return null;
        }
        return {
            width: data.width,
            fullWidth: data.fullWidth === true,
            cols: data.cols ?? null,
            rows: data.rows ?? null,
            maximized: data.maximized === true,
        };
    }

    /** State to come back to when the engine reloads. */
    function save() {
        const ref = (item) => (item && items.includes(item) ? item.windows[0].id : null);
        return {
            layout: "bento",
            version: 1,
            gravity: grid.gravity,
            colsPerView: metrics.colsPerView,
            rows: grid.rows,
            items: items.map((item) => ({
                key: item.key,
                windows: item.windows.map((win) => win.id),
                active: item.active,
                area: grid.area(item).toJSON(),
                ...intentOf(item),
                fullscreen: item.fullscreen,
                maximized: item.maximized,
                rowToRestore: item.rowToRestore,
                restoreRows: item.restoreRows,
                fittedRows: item.fittedRows,
            })),
            active: ref(active),
            anchor:
                anchor && ref(anchor.item) !== null
                    ? { item: ref(anchor.item), row: anchor.row, col: anchor.col }
                    : null,
            prevOnRemoval:
                prevOnRemoval &&
                ref(prevOnRemoval.opened) !== null &&
                ref(prevOnRemoval.prev) !== null
                    ? { opened: ref(prevOnRemoval.opened), prev: ref(prevOnRemoval.prev) }
                    : null,
            restore:
                restore && ref(restore.item) !== null
                    ? { item: ref(restore.item), offset: restore.offset }
                    : null,
            remembered: [...remembered],
        };
    }

    /**
     * Takes over windows that were there when the engine started: from saved state after a
     * reload, or otherwise from where they were, like when switching from another engine.
     * `rects` has where each was on the canvas, or `null`.
     */
    function adopt(windows, rects, focused, state) {
        // The grid is a horizontal strip, so the camera stays at the top.
        if (ws.camera.y !== 0) {
            moveCamera({ y: 0 }, { animate: false });
        }

        const restored = restoreState(state, windows);
        adoptWindows(
            windows.filter((win) => !restored.has(win.id)),
            rects,
        );
        sync();
        // Fullscreen and maximized windows push the others aside.
        for (const item of items) {
            if (modeOf(item) !== "normal") {
                fitToMode(item);
            }
        }

        const focusedItem = itemOf(focused);
        if (focusedItem !== null) {
            activateMember(
                focusedItem,
                focusedItem.windows.findIndex((w) => w.id === focused.id),
            );
            active = focusedItem;
        }
        active ??= items[0] ?? null;
        if (active !== null) {
            cameraToItem(active);
        }
    }

    /** Puts windows back where `state` from `save` had them. Returns the ids of the windows. */
    function restoreState(state, windows) {
        const restored = new Set();
        if (state?.layout !== "bento" || state.version !== 1 || !Array.isArray(state.items)) {
            return restored;
        }
        const byId = new Map(windows.map((win) => [win.id, win]));
        const byWindow = new Map();

        const placed = [];
        for (const saved of state.items) {
            const intent = readIntent(saved);
            const wins = (Array.isArray(saved.windows) ? saved.windows : [])
                .map((id) => byId.get(id))
                .filter((win) => win && !restored.has(win.id));
            const area = saved.area;
            const validArea =
                area &&
                [area.col, area.row, area.cols, area.rows].every(Number.isInteger) &&
                area.cols > 0 &&
                area.rows > 0;
            if (intent === null || wins.length === 0 || !validArea) {
                continue;
            }

            const item = makeItem(wins, intent);
            // Keep the item's key, so that bento keeps its animations.
            const id = /^area-(\d+)$/.exec(saved.key ?? "")?.[1];
            if (id !== undefined && !placed.some(([other]) => other.key === saved.key)) {
                item.key = saved.key;
                nextItemId = Math.max(nextItemId, Number(id) + 1);
            }
            item.active = clamp(toInt(saved.active), 0, wins.length - 1);
            item.fullscreen = saved.fullscreen === true;
            item.maximized = saved.maximized === true;
            item.rowToRestore = Number.isInteger(saved.rowToRestore) ? saved.rowToRestore : null;
            item.restoreRows =
                Number.isInteger(saved.restoreRows) && saved.restoreRows > 0
                    ? saved.restoreRows
                    : null;
            item.fittedRows =
                Number.isInteger(saved.fittedRows) && saved.fittedRows > 0 ? saved.fittedRows : null;
            for (const win of wins) {
                restored.add(win.id);
                byWindow.set(win.id, item);
            }
            placed.push([item, Area.from(area)]);
        }

        // The saved areas came from a grid, so they don't overlap, unless the state is broken.
        // Put them back as they were, on as many rows as they had, then apply the current cells
        // and gravity. State saved before the `rows` setting is on the default rows.
        grid.gravity = state.gravity === true;
        grid.rows = validRows(state.rows);
        const overlapping = placed.some(([, a], i) =>
            placed.slice(0, i).some(([, b]) => a.overlaps(b)),
        );
        if (overlapping) {
            for (const [item, area] of placed) grid.insert(item, area);
        } else {
            grid.place(placed);
        }
        items = placed.map(([item]) => item);
        // No `sync` before the rescale: it would take the saved areas for sizes on the current
        // cells.
        rescale(
            Number.isInteger(state.colsPerView) && state.colsPerView > 0
                ? state.colsPerView
                : metrics.colsPerView,
        );
        grid.setGravity(gravityOption());
        sync();

        const find = (id) => byWindow.get(id) ?? null;
        active = find(state.active);
        // The row focus travels along is on the saved grid's rows.
        if (state.anchor && find(state.anchor.item) && validRows(state.rows) === metrics.rows) {
            anchor = {
                item: find(state.anchor.item),
                row: toInt(state.anchor.row),
                col: toInt(state.anchor.col),
            };
        }
        if (
            state.prevOnRemoval &&
            find(state.prevOnRemoval.opened) &&
            find(state.prevOnRemoval.prev)
        ) {
            prevOnRemoval = {
                opened: find(state.prevOnRemoval.opened),
                prev: find(state.prevOnRemoval.prev),
            };
        }
        if (state.restore && find(state.restore.item) && Number.isFinite(state.restore.offset)) {
            restore = { item: find(state.restore.item), offset: state.restore.offset };
        }
        for (const [id, saved] of Array.isArray(state.remembered) ? state.remembered : []) {
            const intent = readIntent(saved);
            if (intent !== null) remember(id, intent);
        }
        return restored;
    }

    /**
     * Adds windows that the engine takes over without saved state. Windows with a place on the
     * canvas go to the cells nearest to it at their size, left to right; the others go after
     * them, in order.
     */
    function adoptWindows(windows, rects) {
        const withRects = sortBy(
            windows.filter((win) => rects.get(win.id) !== null),
            (win) => [rects.get(win.id).x, rects.get(win.id).y],
        );
        for (const win of withRects) {
            const rect = rects.get(win.id);
            const item = makeItem([win], intentForSize(win, rect));
            item.fullscreen = win.mode === "fullscreen";
            item.maximized = win.mode === "maximized";
            const [cols, rows] = spanFor(item);
            grid.place([[item, areaAt(rect.x, rect.y, cols, rows)]]);
            items.push(item);
        }

        let last = null;
        for (const win of windows.filter((win) => rects.get(win.id) === null)) {
            const item = makeItem([win], intentForSize(win, win.size));
            item.fullscreen = win.mode === "fullscreen";
            item.maximized = win.mode === "maximized";
            const [cols, rows] = spanFor(item);
            grid.insertAfter(item, last, cols, rows);
            items.push(item);
            last = item;
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Queries
    // ---------------------------------------------------------------------------------------------

    /** Opens windows at the size of the cells they will cover, as tile sizes like every size. */
    function newWindowSize(info) {
        const borders = info.borders;
        const rules = info.rules;
        const defaultWidth = rulesWidth(rules);
        const defaultHeight = rulesHeight(rules);
        const cols = rules["open-full-width"]
            ? metrics.colsPerView
            : defaultWidth
              ? colsForPreset(defaultWidth, borders.w)
              : null;
        const width = cols === null ? 0 : cellGeometry(new Area(0, 0, cols, 1)).w;
        const rows = defaultHeight ? rowsForPreset(defaultHeight, borders.h) : metrics.rows;
        const height = cellGeometry(new Area(0, 0, 1, rows)).h;
        let size = {
            w: width > 0 ? Math.max(1, Math.floor(width)) : 0,
            h: Math.max(1, Math.floor(height)),
        };

        // A window with a fixed size gets it, and the minimum height always holds.
        const { minSize: min, maxSize: max } = info;
        const limit = (value, lo, hi) => Math.max(hi > 0 ? Math.min(value, hi) : value, lo);
        size = {
            w: size.w === 0 ? 0 : limit(size.w, min.w, max.w),
            h: min.h === max.h && min.h > 0 ? limit(size.h, min.h, max.h) : Math.max(size.h, min.h),
        };
        return size;
    }

    // ---------------------------------------------------------------------------------------------
    // Actions
    // ---------------------------------------------------------------------------------------------
    //
    // The actions by name, as `meta.actions` declares them. Each returns whether it did anything.

    const actions = {
        // Left and right go through the windows of a group first.
        "focus-left": () => focusSideways(Left),
        "focus-right": () => focusSideways(Right),
        "focus-first": () => focusGridEnd(false),
        "focus-last": () => focusGridEnd(true),
        "focus-right-or-first": () => focusSideways(Right) || focusGridEnd(false),
        "focus-left-or-last": () => focusSideways(Left) || focusGridEnd(true),
        "focus-index": ([index]) => focusColumn(index),

        // Up and down can reach the nearest window further down or up, even diagonally. Actions
        // that fall back to something else only count windows sharing columns of cells.
        "focus-down": () => focusGrid(Down),
        "focus-up": () => focusGrid(Up),
        "focus-down-or-left": () => focusDownAdjacent() || focusSideways(Left),
        "focus-down-or-right": () => focusDownAdjacent() || focusSideways(Right),
        "focus-up-or-left": () => focusUpAdjacent() || focusSideways(Left),
        "focus-up-or-right": () => focusUpAdjacent() || focusSideways(Right),

        // Within the stack: the windows covering the same column of cells, a group's in order.
        "focus-stack-top": () => focusInStack(() => 0),
        "focus-stack-bottom": () => focusInStack((n) => n - 1),
        "focus-down-or-top": () => focusDownAdjacent() || focusInStack(() => 0),
        "focus-up-or-bottom": () => focusUpAdjacent() || focusInStack((n) => n - 1),
        "focus-in-stack": ([index]) =>
            focusInStack((n) => clamp((Number.isFinite(index) ? toInt(index) : 1) - 1, 0, n - 1)),

        // A group's windows reorder, and at its ends, the group moves.
        "move-left": () => moveMember(Left) || moveGrid(Left),
        "move-right": () => moveMember(Right) || moveGrid(Right),
        "move-down": () => moveGrid(Down),
        "move-up": () => moveGrid(Up),
        // Go to the start of the strip in the window's own rows, pushing others right, or past
        // its end.
        "move-first": () => moveToColumn(() => [0, Right]),
        "move-last": () => {
            const width = grid.width();
            return moveToColumn(() => [width, Right]);
        },
        "move-to-index": ([index]) => moveToIndex(index),

        // Brings the window on the right under the focused one.
        "stack-from-right": () => {
            const lines = focusLines();
            const right = lines && grid.adjacent(lines.item, Right, lines.row);
            return !!right && changeGrid(() => consume(right, lines.item));
        },
        "unstack": () => {
            if (active === null) return false;
            const item = active;
            return item.windows.length > 1
                ? changeGrid(() => expelMember(item, item.active, Right))
                : changeGrid(() => expel(item, Right));
        },

        "center": () => centerColumn(),
        "center-visible": () => centerVisibleColumns(),

        "set-width": ([change], target) => setWidth(target, change),
        "set-height": ([change], target) => setHeight(target, change),
        "full-height": (args, target) => resizeItem(itemFor(target), null, metrics.rows),
        "cycle-width": () => switchPresetWidth(null, true),
        "cycle-width-back": () => switchPresetWidth(null, false),
        "cycle-height": (args, target) => switchPresetHeight(target, true),
        "cycle-height-back": (args, target) => switchPresetHeight(target, false),
        "toggle-full-width": () => toggleFullWidth(),
        "fill-width": () => expandToAvailableWidth(),

        // Actions on two windows.
        "split-h": () => pick("split-h", (first, second) => split(first, second, true)),
        "split-v": () => pick("split-v", (first, second) => split(first, second, false)),
        swap: () => pick("swap", swap),
        stuff: () => stuff(),
    };

    function runAction(name, args, target) {
        // While picking a seam for `stuff`, the direction keys move between seams, and anything
        // else cancels it.
        if (picking?.action === "stuff" && name !== "stuff") {
            const dir = {
                "focus-left": Left,
                "focus-right": Right,
                "focus-up": Up,
                "focus-down": Down,
            }[name];
            if (dir !== undefined) {
                moveTarget(dir);
                return true;
            }
            picking = null;
        }

        const run = Object.hasOwn(actions, name) ? actions[name] : null;
        return run !== null && !!run(Array.isArray(args) ? args : [], target ?? null);
    }

    return {
        has: (win) => itemOf(win) !== null,
        exposed,

        windowAdded: changes(addWindow),
        windowRemoved: changes(removeWindow),

        /** Takes over the windows that were here when the engine started, `{ win, rect }`. */
        adopt(entries, focused, state) {
            const rects = new Map(entries.map(({ win, rect }) => [win.id, rect ?? null]));
            changes(() => {
                adopt(
                    entries.map(({ win }) => win),
                    rects,
                    focused,
                    state,
                );
                // Groups that were already there show as carousels.
                for (const group of bento.groups) {
                    matchGroup(group);
                }
            })();
        },

        save,

        /** Runs an action; returns whether it did anything. */
        action: changes(runAction),

        /** Focuses the focused item's window, for a space that just became the one shown. */
        focusActive: () => flush(),

        activate: changes(activateWindow),
        modeRequested: changes(requestMode),

        // The grid decides window sizes. A window that can't take the size of its cells, like
        // one with a larger minimum size, is drawn at its own size where its cells are.
        // Its minimum size can change.
        windowChanged: changes(sync),

        /** The monitor's size, scale or working area changed, or the workspace moved to another. */
        viewChanged: changes(reconfigure),
        configChanged: changes(reconfigure),

        groupChanged: changes(matchGroup),
        groupRemoved: changes(dropGroup),

        resizeBegin: changes(resizeBegin),
        resizeUpdate: changes(resizeUpdate),
        resizeEnd: changes(resizeEnd),

        /** A double click on a resize edge: left and right toggle the width, top and bottom the height. */
        edgeDoubleClick: changes((win, edges) => {
            const item = itemOf(win);
            if (item === null) return;
            stopResizeFor(item);
            if (edges.left || edges.right) toggleFullWidth(item);
            if (edges.top || edges.bottom) toggleFullHeight(item);
        }),

        // Swipes. The camera follows the fingers, and the end snaps it to window edges.

        swipeBegin() {
            swiping = true;
        },

        swipeUpdate(delta) {
            ws.camera.move({ x: ws.camera.x + delta }, { animate: false });
        },

        swipeEnd(velocity) {
            swiping = false;
            const projected = ws.camera.x - velocity / (1000 * Math.log(SWIPE_DECELERATION));
            cameraVelocity = velocity;
            try {
                changes(gestureEnd)(velocity, { x: projected, y: 0 });
            } finally {
                cameraVelocity = 0;
            }
        },

        // Dragging windows, see `dragMove` in the engine.

        hold: changes(hold),
        lift: changes(lift),
        dropWindow: changes(dropWindow),
        putBack: changes(putBack),
        scrollBy,
        dragOver,
        dragLeave,

        // Grouping, see `pickToGroup`.
        showGroupPicks(wins) {
            groupPicks = wins.filter((win) => itemOf(win) !== null);
            flush();
        },
        gather: changes(gather),
        leaveGroup: changes(leaveGroup),

        newWindowSize,

        // Moving between workspaces.

        takeOut: changes(takeOut),
        putIn: (out, activate) => changes(putIn)(out, activate),

        /** Takes away what the space drew, for a workspace that's gone. */
        dispose() {
            for (const { container } of carousels.values()) drop(container);
            carousels.clear();
            hintNode?.remove();
            dropNode?.remove();
        },
    };
}

// The engine: one space for each workspace, and what crosses from one to another.

// =================================================================================================
// The window switcher
// =================================================================================================
//
// Alt+Tab: the windows the engine places, the most recently used first, as live copies in rows
// over the focused monitor, with a highlight on the one selected. It lists every window, those of
// the focused monitor, or those of its workspace, and all of them or only those of the focused
// window's app. While the keys that opened it are held, each press of them selects the next
// window, and letting go of them switches to the one selected. A quick press switches to the
// window used before without showing anything, after `switcher-open-delay`.
//
// While it shows, it has the keyboard: Tab and the arrows move the selection, Home and End go to
// the first and last, Return or Space switches, Escape closes it, Delete closes the selected
// window, and A, W and M (or O) list every window, the workspace's or the monitor's, S going
// through them in turn. Its header shows those choices as buttons with their keys, the one listed
// highlighted, and the "Save preference" switch, which P turns on or off: while it's on, the
// switcher opens on what it listed last, kept in the engine's settings, rather than on what its
// bind says. A screen reader hears the selected window's title.
//
// It's drawn on the focused monitor's active workspace, in canvas coordinates fixed to the camera,
// which this engine never zooms. bento's floating windows are above every workspace's drawing,
// so they can cover it.

/** The switcher's actions: whether each goes back, and whether it's for the focused app only. */
const SWITCH_ACTIONS = {
    "switch-windows": { back: false, app: false },
    "switch-windows-back": { back: true, app: false },
    "switch-app-windows": { back: false, app: true },
    "switch-app-windows-back": { back: true, app: true },
};

/** What the switcher says it lists, by scope. */
const SWITCH_SCOPE_NAMES = { all: "All windows", workspace: "This workspace", monitor: "This monitor" };
/** The key that lists each scope, as its button shows it. */
const SWITCH_SCOPE_KEYS = { all: "A", workspace: "W", monitor: "M" };

// The switcher's looks: a panel over the dimmed view, its header above the cards.
const SWITCHER_BACKDROP = "#00000066";
const SWITCHER_PANEL = "#242424f2";
const SWITCHER_PANEL_EDGE = "#ffffff14";
const SWITCHER_CARD = "#ffffff0a";
const SWITCHER_HIGHLIGHT = "#ffffff1f";
const SWITCHER_HIGHLIGHT_EDGE = "#ffffff59";
const SWITCHER_SEGMENTS = "#ffffff0f";
const SWITCHER_SEGMENT_ON = "#ffffff24";
const SWITCHER_TEXT = "#ffffffe6";
const SWITCHER_DIM_TEXT = "#ffffff99";
const SWITCHER_KEY_TEXT = "#ffffff59";
const SWITCHER_TRACK_ON = "#ffffffd9";
const SWITCHER_TRACK_OFF = "#ffffff26";
const SWITCHER_KNOB_ON = "#242424";
const SWITCHER_KNOB_OFF = "#ffffffd9";
const SWITCHER_FONT = "sans 12";
const SWITCHER_HEADER_FONT = "sans bold 12";
const SWITCHER_KEY_FONT = "sans 11";
/** Inside a card, and around a segment's text. */
const SWITCHER_PAD = 10;
/** Inside the panel, around the header and the cards. */
const SWITCHER_PANEL_PAD = 16;
const SWITCHER_GAP = 12;
const SWITCHER_TITLE = 20;
const SWITCHER_HEADER = 32;
/** How far the segments sit inside the scopes' control. */
const SWITCHER_INSET = 3;
/** About how wide a character of `SWITCHER_FONT` is, since text can't be measured. */
const SWITCHER_CHAR = 7.4;
/** The room for a key's letter, after its label. */
const SWITCHER_KEY_W = 12;
const SWITCHER_KEY_GAP = 6;
const SWITCHER_TRACK = { w: 32, h: 18 };
const SWITCHER_SAVE_LABEL = "Save preference";
const SWITCHER_PANEL_RADIUS = 16;
const SWITCHER_RADIUS = 10;
const SWITCHER_THUMB_RADIUS = 6;
/** How it fades in and out, and how the highlight moves: quick, and without overshoot. */
const SWITCHER_MOTION = { duration: 150, curve: "ease-out-cubic" };

/**
 * Makes the window switcher. `activate(win)` switches to a window, wherever it is: shows its
 * workspace, focuses its monitor and brings it into view. The engine passes it each action first,
 * with `action`, which says whether it was the switcher's.
 */
function createSwitcher(bento, activate) {
    /**
     * The switcher going on, or null: `{ scope, appId, held, monitor, windows, selected, timer,
     * root, faded, highlight, cards, titles, watched }`. `held` is the modifiers that opened it,
     * and letting go of all of them switches; `root` is what's drawn, once it shows, and `faded`
     * the nodes in it that fade in and out.
     */
    let open = null;

    const clampSetting = (value, min, max, fallback) =>
        Number.isFinite(value) ? Math.min(Math.max(value, min), max) : fallback;
    const openDelay = () => clampSetting(bento.settings["switcher-open-delay"], 0, 2000, 150);
    const previewHeight = () => clampSetting(bento.settings["switcher-preview-height"], 48, 960, 240);

    /**
     * Whether it saves which windows it lists, and the ones saved, as last written: bento writes
     * them to the settings file after the call, and until it's read again they're kept here.
     */
    let written = null;
    function preference() {
        if (written !== null) return written;
        const scope = bento.settings["switcher-saved-scope"];
        return {
            on: bento.settings["switcher-save-preference"] === true,
            scope: SWITCH_SCOPES.includes(scope) ? scope : "all",
        };
    }
    bento.addEventListener("configchange", () => {
        written = null;
    });

    /** Saves whether it saves its preference, and with it on, that it lists `scope`. */
    function save(on, scope) {
        const saved = preference();
        written = { on, scope: on ? scope : saved.scope };
        if (on !== saved.on) bento.setSetting("switcher-save-preference", on);
        if (on && scope !== saved.scope) bento.setSetting("switcher-saved-scope", scope);
    }

    /**
     * The windows in `scope`, of the app `appId` if it's given, the most recently used first:
     * the focused window, even before bento counts it as used, then by `lastUsed`. Windows never
     * used come after, in the order bento lists them.
     */
    function windowsIn(scope, appId, monitor) {
        const ws = monitor?.activeWorkspace ?? null;
        const listed = bento.windows.filter((win) => {
            if (appId !== null && win.appId !== appId) return false;
            if (scope === "workspace") return win.workspace === ws;
            if (scope === "monitor") return win.workspace.monitor === monitor;
            return true;
        });
        const order = new Map(listed.map((win, i) => [win, i]));
        const focused = bento.focused;
        return listed.sort((a, b) => {
            if (a === focused || b === focused) return a === focused ? -1 : 1;
            if (a.lastUsed !== b.lastUsed) {
                if (a.lastUsed === null) return 1;
                if (b.lastUsed === null) return -1;
                return b.lastUsed - a.lastUsed;
            }
            return order.get(a) - order.get(b);
        });
    }

    /** Handles one of the switcher's actions. Returns whether `name` is one of them. */
    function action(name, args) {
        const spec = SWITCH_ACTIONS[name];
        if (spec === undefined) return false;
        const step = spec.back ? -1 : 1;
        if (open !== null) {
            move(step);
            return true;
        }
        const saved = preference();
        const scope = saved.on ? saved.scope : SWITCH_SCOPES.includes(args[0]) ? args[0] : "all";
        const monitor = bento.focusedMonitor;
        const focused = bento.focused;
        const appId = spec.app ? (focused?.appId ?? null) : null;
        const windows = windowsIn(scope, appId, monitor);
        if (windows.length === 0) return true;
        // Going forward from the focused window, which is listed first, selects the one used
        // before it.
        let selected = step > 0 ? 0 : windows.length - 1;
        if (step > 0 && windows[0] === focused && windows.length > 1) selected = 1;
        // The keys that opened it, which it stays open for. Shift goes back, so it doesn't count.
        const mods = bento.modifiers;
        const held = ["alt", "super", "ctrl"].filter((key) => mods[key]);
        if (held.length === 0) {
            // From the command line, or a bind without modifiers: switch at once.
            activate(windows[selected]);
            return true;
        }
        open = {
            scope,
            appId,
            held,
            monitor,
            windows,
            selected,
            timer: null,
            root: null,
            faded: [],
            highlight: null,
            cards: [],
            titles: new Map(),
            watched: [],
        };
        watch();
        bento.grabKeyboard();
        const delay = openDelay();
        if (delay > 0) {
            open.timer = bento.setTimeout(show, delay);
        } else {
            show();
        }
        announce();
        bento.stateChanged();
        return true;
    }

    /** Follows the listed windows: a title changing, or a window going away. */
    function watch() {
        const state = open;
        for (const win of state.windows) {
            const changed = () => {
                const text = state.titles.get(win.id);
                if (open === state && text !== undefined) text.set({ text: titleOf(win) });
            };
            const removed = () => {
                if (open === state) forget(win);
            };
            win.addEventListener("change", changed);
            win.addEventListener("remove", removed);
            state.watched.push([win, changed, removed]);
        }
    }

    function unwatch(state) {
        for (const [win, changed, removed] of state.watched) {
            win.removeEventListener("change", changed);
            win.removeEventListener("remove", removed);
        }
        state.watched = [];
    }

    const titleOf = (win) => win.title ?? win.appId ?? "";

    /** Takes a window that went away out of the list, keeping the selection where it was. */
    function forget(win) {
        const at = open.windows.indexOf(win);
        if (at === -1) return;
        open.windows.splice(at, 1);
        if (at < open.selected || open.selected === open.windows.length) {
            open.selected = Math.max(0, open.selected - 1);
        }
        redraw();
        bento.stateChanged();
    }

    /** Lists other windows, keeping the selected one selected if it's still listed. */
    function setScope(scope) {
        if (scope === open.scope) return;
        const selected = open.windows[open.selected];
        unwatch(open);
        open.scope = scope;
        open.windows = windowsIn(scope, open.appId, open.monitor);
        open.selected = Math.max(0, open.windows.indexOf(selected));
        watch();
        if (preference().on) save(true, scope);
        redraw();
        announce(true);
        bento.stateChanged();
    }

    /** Turns saving which windows it lists on or off, saving what it lists now if on. */
    function togglePreference() {
        const on = !preference().on;
        save(on, open.scope);
        redraw();
        bento.announce(on ? "Save preference on" : "Save preference off");
        bento.stateChanged();
    }

    function move(step) {
        const count = open.windows.length;
        if (count > 0) select((open.selected + step + count) % count);
    }

    function select(i) {
        if (i === open.selected || i < 0 || i >= open.windows.length) return;
        open.selected = i;
        const card = open.cards[i];
        if (open.highlight !== null && card !== undefined) {
            open.highlight.set({ rect: card.card });
        }
        announce();
        bento.stateChanged();
    }

    /** Has a screen reader say the selected window, after what's listed if `scope`. */
    function announce(scope = false) {
        const win = open.windows[open.selected];
        const what = win === undefined ? "No windows" : titleOf(win);
        bento.announce(scope ? `${SWITCH_SCOPE_NAMES[open.scope]}, ${what}` : what);
    }

    /** Closes the switcher, switching to the selected window if `pick`. */
    function close(pick, { release = true } = {}) {
        const state = open;
        if (state === null) return;
        open = null;
        if (state.timer !== null) bento.clearTimeout(state.timer);
        unwatch(state);
        if (state.root !== null) {
            const root = state.root;
            for (const node of state.faded) node.set({ opacity: 0 });
            bento.setTimeout(() => root.remove(), SWITCHER_MOTION.duration);
        }
        if (release && bento.keyboardGrabbed) bento.releaseKeyboard();
        const win = state.windows[state.selected];
        if (pick && win !== undefined && bento.window(win.id) !== null) activate(win);
        bento.stateChanged();
    }

    function show() {
        open.timer = null;
        redraw();
    }

    /**
     * Draws what's listed, if it shows: after the open delay.
     *
     * It fades in and out piece by piece: each box, text and copy has its own opacity, and what
     * holds others, like a card that takes clicks, has none and never fades. A node that fades
     * with what's under it is drawn offscreen as one each frame, which for something as big as
     * the monitor costs frames at the start of the fade.
     */
    function redraw() {
        if (open.timer !== null) return;
        const monitor = bento.monitors.includes(open.monitor) ? open.monitor : bento.focusedMonitor;
        if (monitor === null) {
            close(false);
            return;
        }
        const ws = monitor.activeWorkspace;
        const fresh = open.root === null;
        open.root?.remove();
        // The view's top left on the canvas: the camera, which is never zoomed.
        const origin = { x: ws.camera.x, y: ws.camera.y };
        const at = (r) => ({ x: r.x + origin.x, y: r.y + origin.y, w: r.w, h: r.h });
        const root = bento.createNode("box", { rect: at({ x: 0, y: 0, ...monitor.size }) });
        open.faded = [];
        /** A node that fades on its own: in, when the switcher first shows, and out with it. */
        const piece = (kind, props) => {
            const node = bento.createNode(kind, {
                ...props,
                opacity: 1,
                transitions: { ...props.transitions, opacity: SWITCHER_MOTION },
                // Only fading in when it first shows: a redraw replaces it in place.
                ...(fresh ? { enter: { opacity: 0 } } : {}),
            });
            open.faded.push(node);
            return node;
        };
        const backdrop = piece("box", {
            rect: at({ x: 0, y: 0, ...monitor.size }),
            background: SWITCHER_BACKDROP,
            interactive: true,
        });
        backdrop.addEventListener("click", () => close(false));
        root.append(backdrop);

        const parts = headerParts();
        const { panel, header, body, cards } = layoutCards(monitor, open.windows, previewHeight(), parts.w);
        // Interactive, so that a click between what's on it doesn't close it as the backdrop does.
        root.append(
            piece("box", {
                rect: at(panel),
                cornerRadius: SWITCHER_PANEL_RADIUS,
                background: SWITCHER_PANEL,
                border: { width: 1, color: SWITCHER_PANEL_EDGE },
                interactive: true,
            }),
        );
        drawHeader(root, monitor, at, header, parts, piece);
        if (open.windows.length === 0) {
            root.append(
                piece("text", {
                    rect: at(body),
                    text: "No windows",
                    font: SWITCHER_FONT,
                    color: SWITCHER_DIM_TEXT,
                }),
            );
        }

        open.cards = cards.map((c) => ({ card: at(c.card), thumb: at(c.thumb), title: at(c.title) }));
        // Every card shows its frame, so that a window that's dark or see-through still has one,
        // under the highlight, which is under what the cards show.
        for (const c of open.cards) {
            root.append(piece("box", { rect: c.card, cornerRadius: SWITCHER_RADIUS, background: SWITCHER_CARD }));
        }
        open.highlight = null;
        if (open.cards.length > 0) {
            open.highlight = piece("box", {
                rect: open.cards[open.selected].card,
                cornerRadius: SWITCHER_RADIUS,
                background: SWITCHER_HIGHLIGHT,
                border: { width: 1, color: SWITCHER_HIGHLIGHT_EDGE },
                transitions: { rect: SWITCHER_MOTION },
            });
            root.append(open.highlight);
        }
        open.titles = new Map();
        open.windows.forEach((win, i) => {
            const c = open.cards[i];
            const card = bento.createNode("box", { rect: c.card, interactive: true });
            card.addEventListener("click", () => {
                if (open === null) return;
                open.selected = i;
                close(true);
            });
            // Only moving onto a card selects it, so that one opening under a still pointer
            // doesn't take the selection from the keyboard.
            card.addEventListener("pointermove", () => {
                if (open !== null) select(i);
            });
            card.append(piece("copy", { window: win, rect: c.thumb, cornerRadius: SWITCHER_THUMB_RADIUS }));
            const title = piece("text", {
                rect: c.title,
                text: titleOf(win),
                font: SWITCHER_FONT,
                color: SWITCHER_TEXT,
            });
            card.append(title);
            open.titles.set(win.id, title);
            root.append(card);
        });
        ws.tree.append(root);
        open.root = root;
    }

    const textWidth = (text) => Math.ceil(text.length * SWITCHER_CHAR);

    /**
     * The header's parts and the room each takes: the focused app's id, if it lists only that
     * app's windows, the scopes' control with a segment for each, and the "Save preference"
     * switch. `w` is the least the header takes, with room between the scopes and the switch.
     */
    function headerParts() {
        const segments = SWITCH_SCOPES.map((scope) => {
            const label = SWITCH_SCOPE_NAMES[scope];
            const w = SWITCHER_PAD + textWidth(label) + SWITCHER_KEY_GAP + SWITCHER_KEY_W + SWITCHER_PAD;
            return { scope, label, w };
        });
        const app = open.appId === null ? 0 : textWidth(open.appId) + SWITCHER_GAP;
        const scopes = segments.reduce((sum, s) => sum + s.w, 0) + 2 * SWITCHER_INSET;
        const save =
            textWidth(SWITCHER_SAVE_LABEL) + SWITCHER_KEY_GAP + SWITCHER_KEY_W + SWITCHER_GAP + SWITCHER_TRACK.w;
        return { segments, app, scopes, save, w: app + scopes + 3 * SWITCHER_GAP + save };
    }

    /**
     * Draws the header in `header`: on the left the app's id and a segmented control of the
     * scopes, the one listed lit, each with its key after it; on the right the "Save preference"
     * switch with its key. Clicking a segment or the switch does what its key does. `piece` makes
     * what's drawn, which fades on its own.
     */
    function drawHeader(root, monitor, at, header, parts, piece) {
        const round = (value) => monitor.round(value);
        const middle = (h) => round(header.y + (header.h - h) / 2);
        const text = (rect, value, font, color) => piece("text", { rect: at(rect), text: value, font, color });
        /** A label, then its key: in a `h` tall row at `x`, `y`. */
        const labelled = (x, y, h, label, key, color) => [
            text({ x, y, w: textWidth(label), h }, label, SWITCHER_FONT, color),
            text(
                { x: x + textWidth(label) + SWITCHER_KEY_GAP, y, w: SWITCHER_KEY_W, h },
                key,
                SWITCHER_KEY_FONT,
                SWITCHER_KEY_TEXT,
            ),
        ];
        /** What takes clicks on `rect`: drawing nothing itself, so it never fades. */
        const clickable = (rect, click) => {
            const node = bento.createNode("box", { rect: at(rect), interactive: true });
            node.addEventListener("click", () => {
                if (open !== null) click();
            });
            return node;
        };

        let x = header.x;
        if (open.appId !== null) {
            const rect = { x, y: header.y, w: parts.app - SWITCHER_GAP, h: header.h };
            root.append(text(rect, open.appId, SWITCHER_HEADER_FONT, SWITCHER_DIM_TEXT));
            x += parts.app;
        }
        root.append(
            piece("box", {
                rect: at({ x, y: header.y, w: parts.scopes, h: header.h }),
                cornerRadius: header.h / 2,
                background: SWITCHER_SEGMENTS,
            }),
        );
        x += SWITCHER_INSET;
        const h = header.h - 2 * SWITCHER_INSET;
        for (const segment of parts.segments) {
            const current = segment.scope === open.scope;
            const rect = { x: round(x), y: header.y + SWITCHER_INSET, w: segment.w, h };
            if (current) {
                root.append(piece("box", { rect: at(rect), cornerRadius: h / 2, background: SWITCHER_SEGMENT_ON }));
            }
            const node = clickable(rect, () => setScope(segment.scope));
            const color = current ? SWITCHER_TEXT : SWITCHER_DIM_TEXT;
            const key = SWITCH_SCOPE_KEYS[segment.scope];
            for (const part of labelled(rect.x + SWITCHER_PAD, rect.y, h, segment.label, key, color)) {
                node.append(part);
            }
            root.append(node);
            x += segment.w;
        }

        // The switch, at the right end.
        const on = preference().on;
        const save = { x: header.x + header.w - parts.save, y: header.y, w: parts.save, h: header.h };
        const node = clickable(save, togglePreference);
        const color = on ? SWITCHER_TEXT : SWITCHER_DIM_TEXT;
        for (const part of labelled(save.x, save.y, save.h, SWITCHER_SAVE_LABEL, "P", color)) {
            node.append(part);
        }
        const track = {
            x: save.x + save.w - SWITCHER_TRACK.w,
            y: middle(SWITCHER_TRACK.h),
            ...SWITCHER_TRACK,
        };
        node.append(
            piece("box", {
                rect: at(track),
                cornerRadius: track.h / 2,
                background: on ? SWITCHER_TRACK_ON : SWITCHER_TRACK_OFF,
            }),
        );
        const knob = track.h - 4;
        node.append(
            piece("box", {
                rect: at({ x: on ? track.x + track.w - 2 - knob : track.x + 2, y: track.y + 2, w: knob, h: knob }),
                cornerRadius: knob / 2,
                background: on ? SWITCHER_KNOB_ON : SWITCHER_KNOB_OFF,
            }),
        );
        root.append(node);
    }

    /**
     * Where the panel, its header, the cards' area and each card go, in view coordinates: the
     * panel centred on the monitor's working area, at least `headerWidth` wide inside, with the
     * cards in rows centred under the header, as tall as `maxHeight` allows, smaller until they
     * all fit. A card has the window's copy, as wide as its window is for its height within
     * limits, and its title under it.
     */
    function layoutCards(monitor, windows, maxHeight, headerWidth) {
        const view = monitor.workingArea;
        const round = (value) => monitor.round(value);
        const pad = SWITCHER_PANEL_PAD;
        let height = Math.min(maxHeight, Math.round(view.h * 0.35));
        for (let attempt = 0; ; attempt++) {
            const widths = windows.map((win) => {
                const { w, h } = win.size.w > 0 && win.size.h > 0 ? win.size : { w: 16, h: 10 };
                return Math.round(Math.min(Math.max((height * w) / h, height * 0.6), height * 1.8));
            });
            const cardH = SWITCHER_PAD + height + SWITCHER_PAD / 2 + SWITCHER_TITLE + SWITCHER_PAD;
            const maxRow = Math.max(view.w * 0.9 - 2 * pad, headerWidth);
            const rows = [[]];
            let rowW = 0;
            widths.forEach((w, i) => {
                const cardW = w + 2 * SWITCHER_PAD;
                if (rows.at(-1).length > 0 && rowW + SWITCHER_GAP + cardW > maxRow) {
                    rows.push([]);
                    rowW = 0;
                }
                rowW += (rows.at(-1).length > 0 ? SWITCHER_GAP : 0) + cardW;
                rows.at(-1).push(i);
            });
            const rowWidth = (row) =>
                row.reduce((sum, i) => sum + widths[i] + 2 * SWITCHER_PAD, 0) + (row.length - 1) * SWITCHER_GAP;
            const cardsH =
                windows.length === 0 ? SWITCHER_HEADER * 2 : rows.length * cardH + (rows.length - 1) * SWITCHER_GAP;
            const totalH = pad + SWITCHER_HEADER + pad + cardsH + pad;
            if (totalH > view.h * 0.9 && attempt < 8 && height > 24) {
                height = Math.round(height * 0.8);
                continue;
            }
            const innerW = Math.max(headerWidth, ...rows.map(rowWidth));
            const panel = {
                x: round(view.x + (view.w - innerW) / 2 - pad),
                y: round(view.y + (view.h - totalH) / 2),
                w: innerW + 2 * pad,
                h: totalH,
            };
            const header = { x: panel.x + pad, y: panel.y + pad, w: innerW, h: SWITCHER_HEADER };
            const body = { x: header.x, y: header.y + header.h + pad, w: innerW, h: cardsH };
            const cards = [];
            rows.forEach((row, r) => {
                let x = body.x + (innerW - rowWidth(row)) / 2;
                const y = body.y + r * (cardH + SWITCHER_GAP);
                for (const i of row) {
                    const w = widths[i];
                    const cx = round(x);
                    const cy = round(y);
                    cards[i] = {
                        card: { x: cx, y: cy, w: w + 2 * SWITCHER_PAD, h: cardH },
                        thumb: { x: cx + SWITCHER_PAD, y: cy + SWITCHER_PAD, w, h: height },
                        title: {
                            x: cx + SWITCHER_PAD,
                            y: cy + SWITCHER_PAD + height + SWITCHER_PAD / 2,
                            w,
                            h: SWITCHER_TITLE,
                        },
                    };
                    x += w + 2 * SWITCHER_PAD + SWITCHER_GAP;
                }
            });
            return { panel, header, body, cards };
        }
    }

    bento.addEventListener("keydown", (e) => {
        if (open === null) return;
        // The switcher's own keys, whatever they're bound to.
        const spec = e.action === null ? undefined : SWITCH_ACTIONS[e.action.name];
        if (spec !== undefined) {
            move(spec.back ? -1 : 1);
            return;
        }
        switch (e.key) {
            case "Tab":
            case "Right":
            case "Down":
                return move(1);
            case "ISO_Left_Tab":
            case "Left":
            case "Up":
                return move(-1);
            case "Home":
                return select(0);
            case "End":
                return select(open.windows.length - 1);
            case "Return":
            case "KP_Enter":
            case "space":
                return close(true);
            case "Escape":
                e.preventDefault();
                return close(false);
            case "Delete": {
                const win = open.windows[open.selected];
                if (win !== undefined) win.close();
                return;
            }
            case "a":
                return setScope("all");
            case "w":
                return setScope("workspace");
            case "m":
            case "o":
                return setScope("monitor");
            case "s":
                return setScope(SWITCH_SCOPES[(SWITCH_SCOPES.indexOf(open.scope) + 1) % SWITCH_SCOPES.length]);
            case "p":
                return togglePreference();
        }
    });

    // Letting go of the keys that opened it switches.
    bento.addEventListener("modifierschange", (e) => {
        if (open !== null && !open.held.some((key) => e.modifiers[key])) close(true);
    });

    // The keyboard taken from it, like by a click elsewhere or the lock screen, closes it.
    bento.addEventListener("keyboardrelease", (e) => {
        if (open !== null && e.reason !== "engine") close(false, { release: false });
    });

    // A window opening while it shows goes under it.
    bento.addEventListener("windowadd", () => {
        if (open !== null && open.root !== null) open.root.parent?.append(open.root);
    });

    return {
        action,
        /** What the switcher shows, for the engine's exposed state, or null. */
        exposed() {
            if (open === null) return null;
            return {
                scope: open.scope,
                savePreference: preference().on,
                appId: open.appId,
                windows: open.windows.map((win) => win.id),
                selected: open.selected,
                shown: open.root !== null,
            };
        },
    };
}

export default function create(bento) {
    // Focus follows the pointer as the settings say; bento does the focusing. "in-view" is only
    // windows that focusing doesn't scroll the view to.
    const followMouse = () => {
        const mode = bento.settings["focus-follows-mouse"];
        bento.setFocusFollowsMouse(mode !== "never", { maxScroll: mode === "in-view" ? 0 : null });
    };
    followMouse();
    bento.addEventListener("configchange", followMouse);

    /** Spaces by workspace id. */
    const spaces = new Map();
    /** Windows and groups whose events are followed. */
    const followed = new WeakSet();
    /**
     * Windows that were there when the engine started, by workspace: they come to the engine one
     * by one, and a space takes them over together, once the last one arrived.
     */
    const adopting = new Map();

    const geometryOf = (ws) =>
        JSON.stringify([ws.monitor?.name, ws.monitor?.size, ws.monitor?.scale, ws.monitor?.workingArea]);

    function spaceOf(ws) {
        let space = spaces.get(ws.id);
        if (space === undefined) {
            space = createSpace(bento, ws);
            spaces.set(ws.id, space);
            watchWorkspace(ws, space);
        }
        return space;
    }

    /** The space a window is in, if the engine places it. */
    function spaceWith(win) {
        const space = spaces.get(win.workspace?.id);
        return space?.has(win) ? space : undefined;
    }

    function watchWorkspace(ws, space) {
        let geometry = geometryOf(ws);
        ws.addEventListener("change", () => {
            // Moving to another monitor lays the grid out again; switching to it doesn't.
            const now = geometryOf(ws);
            if (now !== geometry) {
                geometry = now;
                space.viewChanged();
            }
        });
        ws.addEventListener("remove", () => {
            space.dispose();
            spaces.delete(ws.id);
            bento.stateChanged();
        });
        ws.addEventListener("swipebegin", () => space.swipeBegin());
        ws.addEventListener("swipeupdate", (e) => space.swipeUpdate(e.delta));
        ws.addEventListener("swipeend", (e) => space.swipeEnd(e.velocity));
    }

    function watchMonitor(monitor) {
        monitor.addEventListener("change", () => {
            for (const ws of monitor.workspaces) spaces.get(ws.id)?.viewChanged();
        });
    }

    function watchGroup(group) {
        if (followed.has(group)) return;
        followed.add(group);
        group.addEventListener("change", () => matchGroup(group));
        group.addEventListener("remove", () => {
            for (const space of spaces.values()) space.groupRemoved(group);
        });
    }

    function matchGroup(group) {
        spaceWith(group.active)?.groupChanged(group);
    }

    function watchWindow(win) {
        if (followed.has(win)) return;
        followed.add(win);
        win.addEventListener("remove", (e) => {
            if (drag?.win === win) {
                stopDrag();
            }
            spaceWith(win)?.windowRemoved(win, { reason: e.reason });
        });
        win.addEventListener("move", (e) => {
            // bento moved the window with one of its own actions.
            const from = spaces.get(e.from.id);
            if (from?.has(win)) {
                from.windowRemoved(win, { reason: "move" });
                spaceOf(e.to).windowAdded(win, {
                    reason: "move",
                    activate: e.activate,
                    rect: null,
                    nextTo: null,
                });
            }
        });
        win.addEventListener("change", () => spaceWith(win)?.windowChanged(win));
        win.addEventListener("moderequest", (e) => {
            const space = spaceWith(win);
            if (space !== undefined) {
                e.preventDefault();
                space.modeRequested(win, e.mode, { ...e.request });
            }
        });
        win.addEventListener("activaterequest", () => spaceWith(win)?.activate(win));
        win.addEventListener("resizebegin", (e) => {
            // Without the engine's say, bento refuses the resize.
            const space = spaceWith(win);
            if (space === undefined || !space.resizeBegin(win, e)) e.preventDefault();
        });
        win.addEventListener("resizeupdate", (e) => spaceWith(win)?.resizeUpdate(win, e));
        win.addEventListener("resizeend", () => spaceWith(win)?.resizeEnd(win));
        win.addEventListener("edgedoubleclick", (e) =>
            spaceWith(win)?.edgeDoubleClick(win, e.edges),
        );
        win.addEventListener("dragstart", (e) => dragStart(win, e));
        win.addEventListener("dragmove", (e) => dragMove(win, e));
        win.addEventListener("dragend", (e) => {
            if (drag?.win === win) finishDrag(e.dropped);
        });
    }

    // Dragging windows with the pointer. bento runs the drag and tells the window where the
    // pointer goes, and the engine places it. A window holds its place, following the pointer on
    // a rubber band, until the pointer has gone `DRAG_LOOSE_DISTANCE` from where the drag
    // started. Then it comes loose: it leaves the grid and its group, and is drawn see-through
    // under the pointer, above the other windows, on the workspace under the pointer, which
    // shows where it would land and scrolls while the pointer rests near its left or right edge.
    // Letting go puts it there; a cancelled drag puts it back where it came from.

    /**
     * The drag going on, or null: `{ win, offset, start, loose, placed, over, pointer, scroll }`.
     * `offset` is where on the window the pointer holds it, and `start` where the pointer was on
     * the window's workspace when the drag began. Once the window is loose, `loose` is what
     * `lift` gave, with `home`, the workspace and space it came from, and `placed` whether it
     * was drawn under the pointer yet. `over` is the space under the pointer, `pointer` where on
     * it, and `scroll` the timer that scrolls its view.
     */
    let drag = null;

    function dragStart(win, e) {
        if (drag !== null) {
            finishDrag(false);
        }
        if (spaceWith(win) === undefined) return;
        drag = {
            win,
            offset: { ...e.offset },
            start: { ...e.pointer },
            loose: null,
            placed: false,
            over: null,
            pointer: null,
            scroll: null,
        };
    }

    function dragMove(win, e) {
        if (drag?.win !== win) return;
        if (drag.loose === null && !pullLoose(e.workspace, e.pointer)) return;
        follow(e.workspace, e.pointer);
    }

    /**
     * Holds the dragged window in its place on a rubber band while the pointer is near where the
     * drag started, on its workspace, and makes it come loose once the pointer is further.
     * Returns whether it's loose.
     */
    function pullLoose(ws, pointer) {
        const { win, start } = drag;
        const space = spaceWith(win);
        if (ws === null || space === undefined) return false;
        if (ws === win.workspace) {
            const dx = pointer.x - start.x;
            const dy = pointer.y - start.y;
            const pull = (dx * dx + dy * dy) / DRAG_LOOSE_DISTANCE ** 2;
            if (pull < 1) {
                // It gives less the further the pointer goes.
                const give = pull / (2 * pull + 1);
                space.hold(win, { x: dx * give, y: dy * give });
                return false;
            }
        }
        const before = win.rect;
        const loose = space.lift(win);
        if (loose === null) return false;
        // The pointer keeps its place on the window in proportion, for a window that comes out
        // of fullscreen or maximized at a smaller size.
        if (before !== null && before.w > 0 && before.h > 0) {
            drag.offset = {
                x: (drag.offset.x * loose.rect.w) / before.w,
                y: (drag.offset.y * loose.rect.h) / before.h,
            };
        }
        drag.loose = { ...loose, home: { ws: win.workspace, space } };
        win.node.set({ opacity: DRAG_OPACITY, transitions: { opacity: "window-movement" } });
        return true;
    }

    /**
     * Takes the loose window to the workspace under the pointer, and draws it under the pointer
     * there, which shows where it would land. Away from any workspace, it stays where it is.
     */
    function follow(ws, pointer) {
        const { win } = drag;
        const moves = ws !== null && ws !== win.workspace;
        const over = ws === null || (moves && !win.moveTo(ws)) ? null : spaceOf(ws);
        if (over !== drag.over) {
            drag.over?.dragLeave();
            drag.over = over;
        }
        drag.pointer = over === null ? null : { ...pointer };
        if (over === null) {
            stopEdgeScroll();
            return;
        }
        // From where it was on the grid, it slides under the pointer.
        placeLoose(!moves && !drag.placed);
        drag.placed = true;
        edgeScroll();
    }

    /** Draws the loose window under the pointer, at its size, above the others. */
    function placeLoose(animate = false) {
        const { win, offset, pointer, loose, over } = drag;
        const { w, h } = loose.rect;
        const rect = { x: pointer.x - offset.x, y: pointer.y - offset.y, w, h };
        win.place(rect, { animate });
        over.dragOver(win, pointer, rect);
        win.raise();
    }

    /** Scrolls the view under the loose window while the pointer rests near its edge. */
    function edgeScroll() {
        if (edgeSpeed() === 0) {
            stopEdgeScroll();
        } else {
            drag.scroll ??= bento.setTimeout(scrollTick, EDGE_SCROLL_DELAY);
        }
    }

    function scrollTick() {
        if (drag === null) return;
        drag.scroll = null;
        const speed = edgeSpeed();
        if (speed === 0) return;
        const dx = drag.over.scrollBy((speed * EDGE_SCROLL_TICK) / 1000);
        if (dx !== 0) {
            // The pointer stays still on screen, so it goes along the canvas with the view.
            drag.pointer = { x: drag.pointer.x + dx, y: drag.pointer.y };
            placeLoose();
        }
        drag.scroll = bento.setTimeout(scrollTick, EDGE_SCROLL_TICK);
    }

    /** How fast the view under the pointer scrolls, see `edgeScrollSpeed`. */
    function edgeSpeed() {
        const { camera, monitor } = drag.win.workspace;
        const x = (drag.pointer.x - camera.x) * camera.zoom;
        return edgeScrollSpeed(x, monitor.workingArea);
    }

    function stopEdgeScroll() {
        if (drag.scroll !== null) {
            bento.clearTimeout(drag.scroll);
            drag.scroll = null;
        }
    }

    /** Stops following the drag, and takes away what it shows. Returns what it was. */
    function stopDrag() {
        const was = drag;
        stopEdgeScroll();
        drag.over?.dragLeave();
        drag = null;
        return was;
    }

    /**
     * Ends the drag. A loose window lands where it was `dropped` on a workspace, or goes back
     * where it came from; one that never came loose goes back to its place.
     */
    function finishDrag(dropped) {
        const { win, loose, over, pointer } = stopDrag();
        if (loose === null) {
            spaceWith(win)?.hold(win, null);
            return;
        }
        win.node.set({ opacity: 1 });
        if (dropped && over !== null) {
            over.dropWindow(win, pointer, win.rect, loose.intent);
            return;
        }
        // Back to the workspace it came from, unless that's gone.
        const { home } = loose;
        const alive = spaces.get(home.ws.id) === home.space;
        if (alive && (win.workspace === home.ws || win.moveTo(home.ws))) {
            home.space.putBack(win, loose.back, loose.intent);
        } else {
            spaceOf(win.workspace).putBack(win, null, loose.intent);
        }
    }

    // Across spaces.

    /** Moves keyboard focus to a monitor. Returns whether there was one. */
    function focusMonitor(monitor) {
        if (monitor === null || monitor === undefined) return false;
        monitor.focus();
        const ws = monitor.activeWorkspace;
        if (ws.focused === null) spaceOf(ws).focusActive();
        return true;
    }

    /** Shows a workspace, and focuses its window. Returns whether there was one. */
    function focusWorkspace(ws) {
        if (ws === null || ws === undefined) return false;
        ws.show();
        ws.monitor.focus();
        if (ws.focused === null) spaceOf(ws).focusActive();
        return true;
    }

    const below = (ws) => ws.monitor.workspaces[ws.index + 1];
    const above = (ws) => ws.monitor.workspaces[ws.index - 1];

    /** Moves the window of `target`, with its group, to a workspace, and focus goes along. */
    function moveTo(space, target, to) {
        if (to === null || to === undefined || spaceOf(to) === space) return false;
        const out = space.takeOut(target);
        if (out === null) return false;
        for (const win of out.windows) win.moveTo(to);
        spaceOf(to).putIn(out, true);
        focusWorkspace(to);
        return true;
    }

    // Grouping. The `group` action picks the focused window, or unpicks it, while the keys held
    // for it stay down, so that more can be picked by focusing them and pressing the key again.
    // Letting go of the keys groups the picked windows where the first one is, and a single
    // picked window leaves its group. Without keys held, like from the command line, it happens
    // at once.

    /** `{ mods, windows }`: the keys held for the first pick, and the windows picked, in order. */
    let grouping = null;

    /** Whether any of the keys in `mods` is still held in `now`. */
    const stillHeld = (mods, now) => Object.keys(mods).some((key) => mods[key] && now[key]);

    function pickToGroup(win) {
        if (win === null || win === undefined || spaceWith(win) === undefined) {
            return false;
        }
        grouping ??= { mods: { ...bento.modifiers }, windows: [] };
        const at = grouping.windows.indexOf(win);
        if (at === -1) {
            grouping.windows.push(win);
        } else {
            grouping.windows.splice(at, 1);
        }
        if (stillHeld(grouping.mods, bento.modifiers)) {
            showGroupPicks();
        } else {
            finishGrouping();
        }
        return true;
    }

    function finishGrouping() {
        const picked = grouping.windows.filter((win) => spaceWith(win) !== undefined);
        grouping = null;
        showGroupPicks();
        const [first, ...others] = picked;
        if (first === undefined) {
            return;
        }
        // Windows on other workspaces stay where they are.
        const space = spaceWith(first);
        if (others.length === 0) {
            space.leaveGroup(first);
        } else {
            space.gather(first, others.filter((win) => spaceWith(win) === space));
        }
    }

    function showGroupPicks() {
        const picked = grouping?.windows ?? [];
        for (const space of spaces.values()) {
            space.showGroupPicks(picked);
        }
    }

    bento.addEventListener("modifierschange", (e) => {
        if (grouping !== null && !stillHeld(grouping.mods, e.modifiers)) {
            finishGrouping();
        }
    });

    /**
     * Actions that go on to another monitor or workspace, alone or when the grid can't do what
     * they say. The others are the space's own. Each gets the workspace, its space, the window
     * the action is for and the arguments.
     */
    const across = {
        group: (ws, space, target) => pickToGroup(target ?? ws.focused),
        "focus-left-or-monitor": (ws, space, target) =>
            space.action("focus-left", [], target) || focusMonitor(ws.monitor.left),
        "focus-right-or-monitor": (ws, space, target) =>
            space.action("focus-right", [], target) || focusMonitor(ws.monitor.right),
        "focus-up-or-workspace": (ws, space, target) =>
            space.action("focus-up", [], target) || focusWorkspace(above(ws)),
        "focus-down-or-workspace": (ws, space, target) =>
            space.action("focus-down", [], target) || focusWorkspace(below(ws)),

        "move-left-or-to-monitor": (ws, space, target) =>
            space.action("move-left", [], target) ||
            moveTo(space, target, ws.monitor.left?.activeWorkspace),
        "move-up-or-to-workspace": (ws, space, target) =>
            space.action("move-up", [], target) || moveTo(space, target, above(ws)),
        "move-down-or-to-workspace": (ws, space, target) =>
            space.action("move-down", [], target) || moveTo(space, target, below(ws)),

        "move-to-workspace": (ws, space, target, args) => moveTo(space, target, args[0]),
        "move-to-monitor": (ws, space, target, args) =>
            moveTo(space, target, args[0]?.activeWorkspace),
    };

    // The window switcher: switching to a window shows its workspace, focuses its monitor, and
    // brings it into view in its space.
    const switcher = createSwitcher(bento, (win) => {
        const ws = win.workspace;
        ws.show();
        ws.monitor.focus();
        spaceWith(win)?.activate(win);
    });

    // What an app drags, like a file: the view under it scrolls while it rests near the left or
    // right edge, the same as for a dragged window, unless `scroll-when-dragging` is off.
    const dnd = { dragging: false, workspace: null, pointer: null, timer: null };

    function stopDndScroll() {
        if (dnd.timer !== null) bento.clearTimeout(dnd.timer);
        dnd.timer = null;
    }

    /** How fast the view under what an app drags scrolls, or 0. */
    function dndSpeed() {
        const ws = dnd.workspace;
        if (ws === null || dnd.pointer === null || ws.settings["scroll-when-dragging"] === false) {
            return 0;
        }
        const x = (dnd.pointer.x - ws.camera.x) * ws.camera.zoom;
        return edgeScrollSpeed(x, ws.monitor.workingArea);
    }

    function dndScroll() {
        dnd.timer = null;
        const speed = dndSpeed();
        const space = dnd.workspace === null ? undefined : spaces.get(dnd.workspace.id);
        if (speed === 0 || space === undefined) return;
        const dx = space.scrollBy((speed * EDGE_SCROLL_TICK) / 1000);
        if (dx === 0) return;
        // The pointer stays still on screen, so it goes along the canvas with the view.
        dnd.pointer = { x: dnd.pointer.x + dx, y: dnd.pointer.y };
        dnd.timer = bento.setTimeout(dndScroll, EDGE_SCROLL_TICK);
    }

    bento.addEventListener("dndstart", () => {
        dnd.dragging = true;
    });
    bento.addEventListener("dndmove", (e) => {
        if (!dnd.dragging) return;
        dnd.workspace = e.workspace;
        dnd.pointer = e.pointer;
        if (dndSpeed() === 0) {
            stopDndScroll();
        } else if (dnd.timer === null) {
            dnd.timer = bento.setTimeout(dndScroll, EDGE_SCROLL_DELAY);
        }
    });
    bento.addEventListener("dndend", () => {
        stopDndScroll();
        Object.assign(dnd, { dragging: false, workspace: null, pointer: null });
    });

    // Listening.

    bento.addEventListener("monitoradd", (e) => watchMonitor(e.monitor));
    bento.addEventListener("workspaceadd", (e) => spaceOf(e.workspace));
    bento.addEventListener("groupadd", (e) => {
        watchGroup(e.group);
        matchGroup(e.group);
    });
    bento.addEventListener("configchange", () => {
        for (const space of spaces.values()) space.configChanged();
    });
    bento.addEventListener("newwindowsize", (e) => e.respondWith(spaceOf(e.workspace).newWindowSize(e)));

    bento.addEventListener("windowadd", (e) => {
        const win = e.window;
        watchWindow(win);
        const ws = win.workspace;
        const pending = adopting.get(ws.id);
        if (e.reason === "adopt" && pending !== undefined) {
            pending.entries.push({ win, rect: e.rect, activate: e.activate });
            if (pending.entries.length === pending.expected) {
                adopting.delete(ws.id);
                const state = bento.savedState?.workspaces?.[ws.id] ?? null;
                const focused = pending.entries.find((entry) => entry.activate)?.win ?? null;
                spaceOf(ws).adopt(pending.entries, focused, state);
            }
            return;
        }
        spaceOf(ws).windowAdded(win, {
            reason: e.reason,
            activate: e.activate,
            rect: e.rect,
            nextTo: e.nextTo,
        });
    });

    bento.addEventListener("action", (e) => {
        if (switcher.action(e.name, e.args)) return;
        const ws = e.window?.workspace ?? bento.focusedMonitor?.activeWorkspace;
        if (ws === null || ws === undefined) return;
        const space = spaceOf(ws);
        // An action on a window the engine doesn't place, like a floating one, is for the space.
        const target = e.window !== null && space.has(e.window) ? e.window : null;
        const args = [...e.args];
        if (Object.hasOwn(across, e.name)) {
            across[e.name](ws, space, target, args);
        } else {
            space.action(e.name, args, target);
        }
    });

    bento.addEventListener("unload", (e) => {
        e.saveState({
            workspaces: Object.fromEntries([...spaces].map(([id, space]) => [id, space.save()])),
        });
    });

    bento.exposeState(() => ({
        workspaces: [...spaces].map(([id, space]) => ({ id, ...space.exposed() })),
        switcher: switcher.exposed(),
    }));

    // What's there already.

    for (const monitor of bento.monitors) {
        watchMonitor(monitor);
        for (const ws of monitor.workspaces) {
            spaceOf(ws);
            if (ws.windows.length > 0) {
                adopting.set(ws.id, { expected: ws.windows.length, entries: [] });
            }
        }
    }
    for (const group of bento.groups) watchGroup(group);
}

// =================================================================================================
// Helpers
// =================================================================================================

/**
 * Speed to scroll the view at, in px/s, for a dragged window with the pointer at `x` in the view,
 * whose working area is `area`: towards the edge the pointer is near, faster nearer to it, and 0
 * away from the edges.
 */
function edgeScrollSpeed(x, area) {
    const width = Math.min(EDGE_SCROLL_WIDTH, area.w / 2);
    if (width < 0.01) {
        return 0;
    }
    const at = clamp(x - area.x, 0, area.w);
    const into = at < width ? at - width : area.w - at < width ? width - (area.w - at) : 0;
    return (into / width) * EDGE_SCROLL_SPEED;
}

/**
 * Camera offset from a window at `newColX` of `newColWidth` that keeps it in view, given the
 * camera's left edge at `curX` and the view `viewWidth` wide. Like niri: windows already in view
 * stay where they are, and others scroll in on the side that moves the view the least.
 */
function computeNewViewOffset(curX, viewWidth, newColX, newColWidth, gaps) {
    // If the window is wider than the view, always left-align it.
    if (viewWidth <= newColWidth) {
        return 0;
    }

    // Compute the padding in case it needs to be smaller due to large tile width.
    const padding = clamp((viewWidth - newColWidth) / 2, 0, gaps);

    // Compute the desired new X with padding.
    const newX = newColX - padding;
    const newRightX = newColX + newColWidth + padding;

    // If the window is already fully visible, leave the view as is.
    if (curX <= newX && newRightX <= curX + viewWidth) {
        return -(newColX - curX);
    }

    // Otherwise, prefer the alignment that results in less motion from the current position.
    const distToLeft = Math.abs(curX - newX);
    const distToRight = Math.abs(curX + viewWidth - newRightX);
    return distToLeft <= distToRight ? -padding : -(viewWidth - padding - newColWidth);
}

/** Middle of an area, in cells. */
function centerOf(area) {
    return { x: area.col + area.cols / 2, y: area.row + area.rows / 2 };
}

/** `color` without its alpha, if it has one. */
function opaque(color) {
    return color.length === 9 ? color.slice(0, 7) : color.length === 5 ? color.slice(0, 4) : color;
}

/** Splits `total` cells in three, as evenly as possible, giving the middle the extra cell first. */
function thirds(total) {
    const base = Math.floor(total / 3);
    const rest = total % 3;
    return [base + (rest > 1 ? 1 : 0), base + (rest > 0 ? 1 : 0), base];
}
