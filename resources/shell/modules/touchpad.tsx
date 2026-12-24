// The touchpad, which `toggle-touchpad` turns off and on: how it is, for a tile that switches it,
// and the on-screen indicator of it switched elsewhere, as by a laptop's key.

import { action, touchpad } from "bento";
import { createEffect } from "solid-js";
import { Indicator, IndicatorSwitch, indicate } from "bento:modules/ui";

// Until when a change is the shell's own, from a tile that shows it already.
let quietUntil = 0;

const iconOf = (on: boolean) => (on ? "input-touchpad-symbolic" : "touchpad-disabled-symbolic");

/** How a tile shows it: only where there's one. */
export const touchpadState = () => ({
  there: touchpad() !== null,
  active: Boolean(touchpad()?.on),
  icon: iconOf(touchpad()?.on ?? true),
  subtitle: touchpad()?.offInConfig ? "Off in Settings" : touchpad()?.on ? "On" : "Off",
});

/** Turns it off or back on. One that's off in bento's settings is turned on there. */
export function switchTouchpad() {
  if (touchpad()?.offInConfig) {
    action("spawn", ["bento-settings", "touchpad"]);
    return;
  }
  quietUntil = Date.now() + 1000;
  action("toggle-touchpad");
}

/** Whether the touchpad is on, for a moment after it's switched elsewhere. */
export function TouchpadIndicator() {
  createEffect(
    () => touchpad()?.on,
    (now, before) => {
      // One plugged in or taken out isn't one switched.
      if (now === undefined || before === undefined || now === before) return;
      if (Date.now() >= quietUntil) indicate("touchpad");
    },
  );
  const on = () => Boolean(touchpad()?.on);
  return (
    <Indicator name="touchpad">
      <IndicatorSwitch icon={iconOf(on())} title="Touchpad" on={on()} />
    </Indicator>
  );
}
