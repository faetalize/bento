// Tests for the window switcher and the scrolling while an app drags something, which niri.js and
// bento.js each have: the same tests for both.

import { test, describe } from "node:test";
import assert from "node:assert/strict";

import { TestHost } from "./host.js";

/** What the switcher shows, from the state the engine exposes, or null. */
const switcher = (host) => host.exposedState().switcher;

/** The copies of windows drawn on a workspace, by window id, in drawing order. */
function copies(host, workspace = host.activeWorkspace().id) {
    const tree = host.tree(workspace);
    return tree
        .order()
        .map((id) => tree.node(id))
        .filter((node) => node.kind === "copy")
        .map((node) => node.props.window);
}

for (const engine of ["niri.js", "bento.js"]) {
    describe(engine, () => {
        /**
         * A host with Alt+Tab, Alt+Shift+Tab (`ISO_Left_Tab`) and Alt+` bound to the switcher, and
         * three windows used in order: `a`, then `b`, then `c`, which has the focus.
         */
        async function setUp(opts) {
            const host = await TestHost.load(`../${engine}`, opts);
            host.bind("Tab", { action: { name: "switch-windows" } });
            host.bind("ISO_Left_Tab", { action: { name: "switch-windows-back" } });
            host.bind("grave", { action: { name: "switch-app-windows" } });
            const size = { w: 800, h: 600 };
            const a = host.open({ title: "a", appId: "one", size });
            const b = host.open({ title: "b", appId: "two", size });
            const c = host.open({ title: "c", appId: "one", size });
            host.use(a, 1);
            host.use(b, 2);
            host.use(c, 3);
            return { host, a, b, c };
        }

        test("a quick press switches to the window used before, showing nothing", async () => {
            const { host, b } = await setUp();
            host.setModifiers({ alt: true });
            host.key("Tab");
            assert.equal(switcher(host).shown, false);
            host.setModifiers({});
            assert.equal(switcher(host), null);
            assert.equal(host.focused(), b);
            assert.deepEqual(copies(host), []);
            assert.equal(host.keyboard.grabbed, false);
        });

        test("held, it shows after the open delay, and each press selects the next", async () => {
            const { host, a, b, c } = await setUp();
            host.setModifiers({ alt: true });
            host.key("Tab");
            assert.deepEqual(switcher(host).windows, [c, b, a]);
            assert.equal(switcher(host).selected, 1);
            host.advanceTime(150);
            assert.equal(switcher(host).shown, true);
            assert.deepEqual(copies(host), [c, b, a]);
            // The keyboard is the switcher's, and Tab still goes on through it.
            assert.equal(host.key("Tab"), "engine");
            assert.equal(switcher(host).selected, 2);
            host.key("Tab");
            assert.equal(switcher(host).selected, 0);
            host.key("ISO_Left_Tab");
            assert.equal(switcher(host).selected, 2);
            host.setModifiers({});
            assert.equal(host.focused(), a);
            assert.equal(host.keyboard.grabbed, false);
        });

        test("the open delay is a setting", async () => {
            const { host } = await setUp({ settings: { "switcher-open-delay": 0 } });
            host.setModifiers({ alt: true });
            host.key("Tab");
            assert.equal(switcher(host).shown, true);
        });

        test("back starts from the least recently used", async () => {
            const { host, a } = await setUp();
            host.setModifiers({ alt: true });
            host.key("ISO_Left_Tab");
            assert.equal(switcher(host).selected, 2);
            host.setModifiers({});
            assert.equal(host.focused(), a);
        });

        test("Escape closes it without switching", async () => {
            const { host, c } = await setUp();
            host.setModifiers({ alt: true });
            host.key("Tab");
            host.advanceTime(150);
            host.key("Escape");
            assert.equal(switcher(host), null);
            assert.equal(host.keyboard.grabbed, false);
            host.setModifiers({});
            assert.equal(host.focused(), c);
        });

        test("Return switches to the selected window at once", async () => {
            const { host, b } = await setUp();
            host.setModifiers({ alt: true });
            host.key("Tab");
            host.key("Return");
            assert.equal(switcher(host), null);
            assert.equal(host.focused(), b);
        });

        test("whatever keys it's bound to go on through it", async () => {
            const { host, a } = await setUp();
            host.bind("j", { action: { name: "switch-windows" } });
            host.setModifiers({ super: true });
            host.key("j");
            host.key("j");
            assert.equal(switcher(host).selected, 2);
            host.setModifiers({});
            assert.equal(host.focused(), a);
        });

        test("the app's own switch lists only the focused window's app", async () => {
            const { host, a, c } = await setUp();
            host.setModifiers({ alt: true });
            host.key("grave");
            assert.deepEqual(switcher(host).windows, [c, a]);
            assert.equal(switcher(host).appId, "one");
            host.setModifiers({});
            assert.equal(host.focused(), a);
        });

        test("its keys list the workspace's windows or every one", async () => {
            const { host, a, b, c } = await setUp();
            const other = host.workspace(1).id;
            const d = host.open({ title: "d", workspace: other, activate: false, size: { w: 800, h: 600 } });
            host.use(d, 4);
            host.activate(c);
            host.setModifiers({ alt: true });
            host.key("Tab");
            // d was used last, but c has the focus.
            assert.deepEqual(switcher(host).windows, [c, d, b, a]);
            host.key("w");
            assert.equal(switcher(host).scope, "workspace");
            assert.deepEqual(switcher(host).windows, [c, b, a]);
            host.key("a");
            assert.deepEqual(switcher(host).windows, [c, d, b, a]);
            host.key("s");
            assert.equal(switcher(host).scope, "workspace");
            host.key("Escape");
        });

        test("its header shows every scope and the save switch, with their keys", async () => {
            const { host } = await setUp();
            host.setModifiers({ alt: true });
            host.key("Tab");
            host.advanceTime(150);
            const tree = host.tree(host.activeWorkspace().id);
            const texts = tree
                .order()
                .map((id) => tree.node(id))
                .filter((node) => node.kind === "text")
                .map((node) => node.props.text);
            for (const text of ["All windows", "A", "This workspace", "W", "This monitor", "M"]) {
                assert.ok(texts.includes(text), text);
            }
            assert.ok(texts.includes("Save preference") && texts.includes("P"));
            host.key("Escape");
        });

        test("P saves which windows it lists, which it opens on until P turns it off", async () => {
            const { host, a, b, c } = await setUp();
            const other = host.workspace(1).id;
            const d = host.open({ title: "d", workspace: other, activate: false, size: { w: 800, h: 600 } });
            host.use(d, 4);
            host.activate(c);
            host.setModifiers({ alt: true });
            host.key("Tab");
            host.key("w");
            host.key("p");
            assert.equal(switcher(host).savePreference, true);
            assert.deepEqual(host.writtenSettings, [
                ["switcher-save-preference", true],
                ["switcher-saved-scope", "workspace"],
            ]);
            host.key("Escape");
            host.setModifiers({});

            // The bind lists every window, but the saved preference wins.
            host.setModifiers({ alt: true });
            host.key("Tab");
            assert.equal(switcher(host).scope, "workspace");
            assert.deepEqual(switcher(host).windows, [c, b, a]);
            // Another scope is saved as it's picked.
            host.key("m");
            assert.deepEqual(host.writtenSettings.at(-1), ["switcher-saved-scope", "monitor"]);
            host.key("Escape");
            host.setModifiers({});

            host.setModifiers({ alt: true });
            host.key("Tab");
            assert.equal(switcher(host).scope, "monitor");
            host.key("p");
            assert.equal(switcher(host).savePreference, false);
            assert.deepEqual(host.writtenSettings.at(-1), ["switcher-save-preference", false]);
            host.key("Escape");
            host.setModifiers({});

            host.setModifiers({ alt: true });
            host.key("Tab");
            assert.equal(switcher(host).scope, "all");
            assert.deepEqual(switcher(host).windows, [c, d, b, a]);
            host.key("Escape");
        });

        test("switching to a window on another workspace shows that workspace", async () => {
            const { host } = await setUp();
            const other = host.workspace(1).id;
            const d = host.open({ title: "d", workspace: other, activate: false, size: { w: 800, h: 600 } });
            host.use(d, 4);
            host.setModifiers({ alt: true });
            host.key("Tab");
            assert.equal(switcher(host).windows[1], d);
            host.setModifiers({});
            assert.equal(host.activeWorkspace().id, other);
            assert.equal(host.focused(), d);
        });

        test("a window that closes while it shows leaves the list", async () => {
            const { host, a, b, c } = await setUp();
            host.setModifiers({ alt: true });
            host.key("Tab");
            host.advanceTime(150);
            host.key("Tab");
            assert.equal(switcher(host).selected, 2);
            host.close(b);
            assert.deepEqual(switcher(host).windows, [c, a]);
            assert.equal(switcher(host).selected, 1);
            assert.deepEqual(copies(host), [c, a]);
            host.setModifiers({});
            assert.equal(host.focused(), a);
        });

        test("Delete asks the selected window to close", async () => {
            const { host, b } = await setUp();
            host.setModifiers({ alt: true });
            host.key("Tab");
            host.key("Delete");
            assert.deepEqual(host.closeRequests, [b]);
            host.key("Escape");
        });

        test("a screen reader hears the selected window", async () => {
            const { host } = await setUp();
            host.setModifiers({ alt: true });
            host.key("Tab");
            assert.equal(host.announced.at(-1), "b");
            host.key("Tab");
            assert.equal(host.announced.at(-1), "a");
            host.key("w");
            assert.equal(host.announced.at(-1), "This workspace, a");
            host.key("Escape");
        });

        test("from the command line, it switches at once", async () => {
            const { host, b } = await setUp();
            host.action("switch-windows");
            assert.equal(switcher(host), null);
            assert.equal(host.focused(), b);
        });

        test("the view scrolls while what an app drags rests near its edge", async () => {
            const { host } = await setUp();
            const ws = host.activeWorkspace().id;
            // Something to scroll to on the left: the windows go past the view's left edge.
            host.action(engine === "niri.js" ? "focus-column-first" : "focus-left");
            const before = host.camera(ws).x;
            host.dnd(ws, [{ x: before + 1270, y: 300 }], { end: false });
            host.advanceTime(500);
            const after = host.camera(ws).x;
            host.dnd(ws, [], { end: true });
            assert.ok(after > before, `the camera stayed at ${before}`);
        });

        test("scroll-when-dragging off leaves the view where it is", async () => {
            const { host } = await setUp({ settings: { "scroll-when-dragging": false } });
            const ws = host.activeWorkspace().id;
            host.action(engine === "niri.js" ? "focus-column-first" : "focus-left");
            const before = host.camera(ws).x;
            host.dnd(ws, [{ x: before + 1270, y: 300 }], { end: false });
            host.advanceTime(500);
            assert.equal(host.camera(ws).x, before);
        });
    });
}
